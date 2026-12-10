import { SpanStatus } from "../../../Models/AnalyticsModels/Span";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import Service from "../../../Models/DatabaseModels/Service";
import ServiceLevelObjective from "../../../Models/DatabaseModels/ServiceLevelObjective";
import AnalyticsTableName from "../../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../../Types/AnalyticsDatabase/TableColumnType";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import OneUptimeDate from "../../../Types/Date";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import SloStatus from "../../../Types/ServiceLevelObjective/SloStatus";
import {
  DEFAULT_PRODUCTION_VERIFY_MAX_ERROR_RATE_PERCENT,
  DEFAULT_PRODUCTION_VERIFY_MAX_SLO_BURN_RATE,
  DEFAULT_PRODUCTION_VERIFY_WINDOW_MINUTES,
  MAX_PRODUCTION_VERIFY_WINDOW_MINUTES,
  MIN_PRODUCTION_VERIFY_WINDOW_MINUTES,
} from "../../../Types/Workflow/Components/ProductionVerify";
import {
  CanaryMetricEvaluation,
  CanaryMetricStatus,
  CanaryVerdict,
} from "../../../Utils/Release/CanaryAnalyzer";
import { SLO_RELEASE_CHECK_MAX_VERSION_LENGTH } from "../../../Utils/Slo/SloReleaseCheck";
import {
  DbJSONResponse,
  Results,
} from "../../Services/AnalyticsDatabaseService";
import ExceptionInstanceService, {
  EXCEPTION_ORIGINALS_SQL,
} from "../../Services/ExceptionInstanceService";
import MonitorService from "../../Services/MonitorService";
import ServiceLevelObjectiveService from "../../Services/ServiceLevelObjectiveService";
import ServiceService from "../../Services/ServiceService";
import SpanService from "../../Services/SpanService";
import QueryHelper from "../../Types/Database/QueryHelper";
import { getQuerySettings } from "../AnalyticsDatabase/QuerySettingsHelper";
import { SQL, Statement } from "../AnalyticsDatabase/Statement";
import logger from "../Logger";
import SloReleaseCheckMeasurement, {
  SLO_RELEASE_CHECK_SELECT,
} from "../Slo/SloReleaseCheckMeasurement";
import CanaryEvaluationService, {
  CANARY_QUERY_TIME_LIMIT_SECONDS,
  CanaryEvaluationReport,
  CanaryTelemetryReader,
} from "./CanaryEvaluationService";

/*
 * PRODUCTION HEALTH VERIFICATION ENGINE (Issue #13220).
 *
 * Evaluates a service's live production health over a configured lookback window:
 *   - Canary mode (baselineVersion + canaryVersion): delegates to
 *     CanaryEvaluationService for simultaneous cohort statistical scoring.
 *   - Single-service mode: evaluates entry-span error rate, p50/p95/p99 latency,
 *     and original exception rate from ClickHouse.
 *   - Optional SLO burn-rate & deployment-gate checks (ServiceLevelObjective).
 *   - Optional linked Monitor operational-status checks (Monitor).
 *
 * Fails closed by default on tenant mismatch, invalid parameters, missing
 * telemetry (unless allowInsufficientData is true), and telemetry query errors.
 */

export const MAX_VERIFY_SLOS_PER_SERVICE: number = 50;
export const MAX_VERIFY_MONITORS_PER_SERVICE: number = 100;

export enum ProductionHealthMode {
  Canary = "canary",
  SingleService = "single-service",
}

export enum ProductionHealthVerdict {
  Healthy = "Healthy",
  Regressed = "Regressed",
  InsufficientData = "InsufficientData",
  Error = "Error",
}

export type ProductionHealthBreachKind =
  | "canary_regression"
  | "canary_marginal"
  | "insufficient_data"
  | "error_rate"
  | "p99_latency"
  | "exception_rate"
  | "slo_deployment_freeze"
  | "slo_burn_rate"
  | "slo_budget_exhausted"
  | "monitor_unhealthy"
  // A setting the verification was given that it cannot verify with: a bad input.
  | "validation_error"
  /*
   * What it reads could not be read once its settings were accepted: the
   * project's plan, the service, its SLOs or monitors (the database), or
   * its telemetry (ClickHouse) - never a bad input (#13481).
   */
  | "read_error";

export interface ProductionHealthBreach {
  kind: ProductionHealthBreachKind;
  message: string;
  metric?: string | undefined;
  observed?: number | string | undefined;
  threshold?: number | string | undefined;
}

export interface ServiceSpanHealthSnapshot {
  totalSpans: number;
  errorSpans: number;
  p50LatencyMs: number | null;
  p95LatencyMs: number | null;
  p99LatencyMs: number | null;
}

export interface ServiceSloHealthSnapshot {
  sloId: string;
  name: string;
  sloStatus?: string | undefined;
  deploymentsAllowed?: boolean | undefined;
  errorBudgetPolicyTierName?: string | undefined;
  burnRate: number | null;
  targetPercentage?: number | undefined;
}

export interface ServiceMonitorHealthSnapshot {
  monitorId: string;
  name: string;
  statusName: string;
  isOperational: boolean;
  isOffline: boolean;
}

export interface VerifiedServiceSummary {
  serviceId: string;
  name: string;
}

export interface ProductionHealthReader {
  verifyServiceInProject(data: {
    projectId: ObjectID;
    serviceId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<VerifiedServiceSummary | null>;
  readServiceSpanHealth(data: {
    projectId: ObjectID;
    serviceId: ObjectID;
    startTime: Date;
    endTime: Date;
  }): Promise<ServiceSpanHealthSnapshot>;
  readServiceExceptionCount(data: {
    projectId: ObjectID;
    serviceId: ObjectID;
    startTime: Date;
    endTime: Date;
  }): Promise<number>;
  readServiceSloHealth(data: {
    projectId: ObjectID;
    serviceId: ObjectID;
    windowMinutes: number;
    now: Date;
    props: DatabaseCommonInteractionProps;
  }): Promise<Array<ServiceSloHealthSnapshot>>;
  readServiceMonitorHealth(data: {
    projectId: ObjectID;
    serviceId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<Array<ServiceMonitorHealthSnapshot>>;
}

// What a verification checks and how, checked before anything is read (checkSettings).
export interface ProductionHealthSettingsRequest {
  windowMinutes?: number | undefined;
  baselineVersion?: string | undefined;
  canaryVersion?: string | undefined;
  maxErrorRatePercent?: number | undefined;
  maxP99LatencyMs?: number | undefined;
  maxExceptionRatePercent?: number | undefined;
  checkSlos?: boolean | undefined;
  maxSloBurnRate?: number | undefined;
  checkMonitors?: boolean | undefined;
  allowInsufficientData?: boolean | undefined;
}

export interface ProductionHealthVerifyRequest
  extends ProductionHealthSettingsRequest {
  projectId: ObjectID;
  serviceId: ObjectID;
  props: DatabaseCommonInteractionProps;
  now?: Date | undefined;
}

// The settings once checked, with their defaults.
export interface ProductionHealthSettings {
  mode: ProductionHealthMode;
  windowMinutes: number;
  baselineVersion: string;
  canaryVersion: string;
  maxErrorRatePercent: number;
  maxSloBurnRate: number;
  checkSlos: boolean;
  checkMonitors: boolean;
  allowInsufficientData: boolean;
}

/*
 * The mode a verification runs in, from the versions it is given: a canary
 * comparison when it is given a baseline or a canary version - one without
 * the other is refused (checkSettings) - and single-service checks when it
 * is given neither. Read from what it is given, so a run says the mode it
 * was set up in whatever stops it (#13481).
 */
export function getProductionHealthMode(versions: {
  baselineVersion?: unknown;
  canaryVersion?: unknown;
}): ProductionHealthMode {
  const isGiven: (version: unknown) => boolean = (
    version: unknown,
  ): boolean => {
    return (
      version !== undefined &&
      version !== null &&
      (typeof version !== "string" || version.trim() !== "")
    );
  };

  return isGiven(versions.baselineVersion) || isGiven(versions.canaryVersion)
    ? ProductionHealthMode.Canary
    : ProductionHealthMode.SingleService;
}

export interface ProductionHealthVerifyResult {
  isHealthy: boolean;
  healthScore: number;
  verdict: ProductionHealthVerdict;
  mode: ProductionHealthMode;
  summary: string;
  breaches: Array<ProductionHealthBreach>;
  metrics: JSONObject;
}

function toNonNegativeCount(value: unknown): number {
  const parsed: number =
    typeof value === "number" ? value : parseFloat(String(value ?? ""));

  return Number.isFinite(parsed) && parsed > 0 ? Math.round(parsed) : 0;
}

function toFiniteNumberOrNull(value: unknown): number | null {
  if (value === null || value === undefined || value === "") {
    return null;
  }

  const parsed: number =
    typeof value === "number" ? value : parseFloat(String(value));

  return Number.isFinite(parsed) ? parsed : null;
}

function roundTo(value: number, decimals: number): number {
  const factor: number = Math.pow(10, decimals);

  return Math.round(value * factor) / factor;
}

function clampScore(value: number): number {
  if (!Number.isFinite(value)) {
    return 0;
  }

  return Math.max(0, Math.min(100, Math.round(value)));
}

export class DefaultProductionHealthReader implements ProductionHealthReader {
  public static buildServiceSpanStatement(data: {
    projectId: ObjectID;
    serviceId: ObjectID;
    startTime: Date;
    endTime: Date;
  }): Statement {
    const statement: Statement = SQL`
      SELECT
        count() AS spanCount,
        countIf(statusCode = ${{
          type: TableColumnType.Number,
          value: SpanStatus.Error,
        }}) AS errorSpanCount,
        quantile(0.50)(toFloat64(durationUnixNano) / 1000000.0) AS p50Ms,
        quantile(0.95)(toFloat64(durationUnixNano) / 1000000.0) AS p95Ms,
        quantile(0.99)(toFloat64(durationUnixNano) / 1000000.0) AS p99Ms
      FROM ${AnalyticsTableName.Span}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }}
        AND primaryEntityId = ${{
          type: TableColumnType.ObjectID,
          value: data.serviceId,
        }}
        AND startTime >= ${{
          type: TableColumnType.DateTime64,
          value: data.startTime,
        }}
        AND startTime < ${{
          type: TableColumnType.DateTime64,
          value: data.endTime,
        }}
        AND isEntrySpan = 1
        AND retentionDate >= now()`;

    statement.append(
      getQuerySettings({
        maxExecutionTimeInSeconds: CANARY_QUERY_TIME_LIMIT_SECONDS,
        timeoutOverflowMode: "throw",
        boundScanMemory: true,
      }),
    );

    return statement;
  }

  public static buildServiceExceptionStatement(data: {
    projectId: ObjectID;
    serviceId: ObjectID;
    startTime: Date;
    endTime: Date;
  }): Statement {
    const statement: Statement = SQL`
      SELECT
        count() AS exceptionCount
      FROM ${AnalyticsTableName.ExceptionInstance}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }}
        AND primaryEntityId = ${{
          type: TableColumnType.ObjectID,
          value: data.serviceId,
        }}
        AND time >= ${{
          type: TableColumnType.DateTime64,
          value: data.startTime,
        }}
        AND time < ${{
          type: TableColumnType.DateTime64,
          value: data.endTime,
        }}
        AND retentionDate >= now()`;

    // Count only original occurrences, excluding duplicate crash reports (#9923).
    statement.append(` AND ${EXCEPTION_ORIGINALS_SQL}`);
    statement.append(
      getQuerySettings({
        maxExecutionTimeInSeconds: CANARY_QUERY_TIME_LIMIT_SECONDS,
        timeoutOverflowMode: "throw",
        boundScanMemory: true,
      }),
    );

    return statement;
  }

  public async verifyServiceInProject(data: {
    projectId: ObjectID;
    serviceId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<VerifiedServiceSummary | null> {
    const service: Service | null = await ServiceService.findOneBy({
      query: {
        _id: data.serviceId.toString(),
        projectId: data.projectId,
        isArchived: false,
      },
      select: {
        _id: true,
        name: true,
        projectId: true,
      },
      props: data.props,
    });

    if (
      !service ||
      !service._id ||
      service.projectId?.toString().toLowerCase() !==
        data.projectId.toString().toLowerCase()
    ) {
      return null;
    }

    return {
      serviceId: service._id.toString(),
      name: service.name || service._id.toString(),
    };
  }

  public async readServiceSpanHealth(data: {
    projectId: ObjectID;
    serviceId: ObjectID;
    startTime: Date;
    endTime: Date;
  }): Promise<ServiceSpanHealthSnapshot> {
    const statement: Statement =
      DefaultProductionHealthReader.buildServiceSpanStatement(data);
    const result: Results = await SpanService.executeQuery(statement);
    const response: DbJSONResponse = await result.json<{
      data?: Array<JSONObject>;
    }>();
    const row: JSONObject | undefined = (response.data || [])[0];

    if (!row) {
      return {
        totalSpans: 0,
        errorSpans: 0,
        p50LatencyMs: null,
        p95LatencyMs: null,
        p99LatencyMs: null,
      };
    }

    const totalSpans: number = toNonNegativeCount(row["spanCount"]);
    const errorSpans: number = Math.min(
      totalSpans,
      toNonNegativeCount(row["errorSpanCount"]),
    );

    return {
      totalSpans,
      errorSpans,
      p50LatencyMs: totalSpans > 0 ? toFiniteNumberOrNull(row["p50Ms"]) : null,
      p95LatencyMs: totalSpans > 0 ? toFiniteNumberOrNull(row["p95Ms"]) : null,
      p99LatencyMs: totalSpans > 0 ? toFiniteNumberOrNull(row["p99Ms"]) : null,
    };
  }

  public async readServiceExceptionCount(data: {
    projectId: ObjectID;
    serviceId: ObjectID;
    startTime: Date;
    endTime: Date;
  }): Promise<number> {
    const statement: Statement =
      DefaultProductionHealthReader.buildServiceExceptionStatement(data);
    const result: Results =
      await ExceptionInstanceService.executeQuery(statement);
    const response: DbJSONResponse = await result.json<{
      data?: Array<JSONObject>;
    }>();
    const row: JSONObject | undefined = (response.data || [])[0];

    return row ? toNonNegativeCount(row["exceptionCount"]) : 0;
  }

  public async readServiceSloHealth(data: {
    projectId: ObjectID;
    serviceId: ObjectID;
    windowMinutes: number;
    now: Date;
    props: DatabaseCommonInteractionProps;
  }): Promise<Array<ServiceSloHealthSnapshot>> {
    const slos: Array<ServiceLevelObjective> =
      await ServiceLevelObjectiveService.findBy({
        query: {
          projectId: data.projectId,
          isEnabled: true,
          isArchived: false,
          services: QueryHelper.inRelationArray([data.serviceId]),
        } as never,
        select: {
          ...SLO_RELEASE_CHECK_SELECT,
          currentBurnRate: true,
        } as never,
        limit: MAX_VERIFY_SLOS_PER_SERVICE,
        skip: 0,
        props: data.props,
      });

    const snapshots: Array<ServiceSloHealthSnapshot> = [];
    const releaseCheckWindow: number = Math.max(
      1,
      Math.min(360, Math.round(data.windowMinutes)),
    );

    for (const slo of slos) {
      if (
        slo.projectId &&
        slo.projectId.toString().toLowerCase() !==
          data.projectId.toString().toLowerCase()
      ) {
        continue;
      }

      let burnRate: number | null = toFiniteNumberOrNull(slo.currentBurnRate);

      try {
        const measured: { burnRate: number } =
          await SloReleaseCheckMeasurement.measure({
            slo,
            options: {
              windowInMinutes: releaseCheckWindow,
              maxBurnRate: 1,
              minimumRequestCount: 1,
              serviceVersion: null,
              includeDeploymentGate: true,
              failWithStatusCode: false,
            },
            now: data.now,
          });

        if (Number.isFinite(measured.burnRate)) {
          burnRate = measured.burnRate;
        }
      } catch (err) {
        logger.debug(
          `ProductionHealthVerifier: falling back to currentBurnRate for SLO ${slo._id?.toString() || ""}: ${
            err instanceof Error ? err.message : String(err)
          }`,
        );
      }

      snapshots.push({
        sloId: slo._id?.toString() || "",
        name: slo.name || slo._id?.toString() || "SLO",
        ...(slo.sloStatus ? { sloStatus: slo.sloStatus } : {}),
        ...(slo.deploymentsAllowed !== undefined
          ? { deploymentsAllowed: slo.deploymentsAllowed }
          : {}),
        ...(slo.currentErrorBudgetPolicyTierName
          ? { errorBudgetPolicyTierName: slo.currentErrorBudgetPolicyTierName }
          : {}),
        burnRate,
        ...(slo.targetPercentage !== undefined
          ? { targetPercentage: Number(slo.targetPercentage) }
          : {}),
      });
    }

    return snapshots;
  }

  public async readServiceMonitorHealth(data: {
    projectId: ObjectID;
    serviceId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<Array<ServiceMonitorHealthSnapshot>> {
    const monitors: Array<Monitor> = await MonitorService.findBy({
      query: {
        projectId: data.projectId,
        isArchived: false,
        disableActiveMonitoring: false,
        services: QueryHelper.inRelationArray([data.serviceId]),
      } as never,
      select: {
        _id: true,
        name: true,
        projectId: true,
        currentMonitorStatus: {
          _id: true,
          name: true,
          isOperationalState: true,
          isOfflineState: true,
        },
      } as never,
      limit: MAX_VERIFY_MONITORS_PER_SERVICE,
      skip: 0,
      props: data.props,
    });

    const snapshots: Array<ServiceMonitorHealthSnapshot> = [];

    for (const monitor of monitors) {
      if (
        monitor.projectId &&
        monitor.projectId.toString().toLowerCase() !==
          data.projectId.toString().toLowerCase()
      ) {
        continue;
      }

      const statusName: string =
        monitor.currentMonitorStatus?.name || "Unknown";
      const isOffline: boolean =
        monitor.currentMonitorStatus?.isOfflineState === true;
      const isOperational: boolean =
        !isOffline &&
        monitor.currentMonitorStatus?.isOperationalState !== false;

      snapshots.push({
        monitorId: monitor._id?.toString() || "",
        name: monitor.name || monitor._id?.toString() || "Monitor",
        statusName,
        isOperational,
        isOffline,
      });
    }

    return snapshots;
  }
}

export function evaluateSloSnapshots(data: {
  slos: ReadonlyArray<ServiceSloHealthSnapshot>;
  maxSloBurnRate: number;
}): { breaches: Array<ProductionHealthBreach>; penalty: number } {
  const breaches: Array<ProductionHealthBreach> = [];
  let penalty: number = 0;

  for (const slo of data.slos) {
    if (slo.deploymentsAllowed === false) {
      breaches.push({
        kind: "slo_deployment_freeze",
        metric: slo.name,
        observed: slo.errorBudgetPolicyTierName || "frozen",
        threshold: "deploymentsAllowed=true",
        message: slo.errorBudgetPolicyTierName
          ? `SLO "${slo.name}" froze deployments (policy tier "${slo.errorBudgetPolicyTierName}").`
          : `SLO "${slo.name}" froze deployments via its error budget policy.`,
      });
      penalty += 40;
    }

    if (slo.sloStatus === SloStatus.BudgetExhausted) {
      breaches.push({
        kind: "slo_budget_exhausted",
        metric: slo.name,
        observed: slo.sloStatus,
        threshold: SloStatus.Healthy,
        message: `SLO "${slo.name}" has exhausted its error budget.`,
      });
      penalty += 35;
    }

    if (
      slo.burnRate !== null &&
      Number.isFinite(slo.burnRate) &&
      slo.burnRate > data.maxSloBurnRate
    ) {
      breaches.push({
        kind: "slo_burn_rate",
        metric: slo.name,
        observed: roundTo(slo.burnRate, 3),
        threshold: data.maxSloBurnRate,
        message: `SLO "${slo.name}" burn rate is ${roundTo(slo.burnRate, 2)}x (max allowed ${data.maxSloBurnRate}x).`,
      });
      penalty += 35;
    }
  }

  return { breaches, penalty };
}

export function evaluateMonitorSnapshots(
  monitors: ReadonlyArray<ServiceMonitorHealthSnapshot>,
): { breaches: Array<ProductionHealthBreach>; penalty: number } {
  const breaches: Array<ProductionHealthBreach> = [];
  let penalty: number = 0;

  for (const monitor of monitors) {
    if (!monitor.isOperational || monitor.isOffline) {
      breaches.push({
        kind: "monitor_unhealthy",
        metric: monitor.name,
        observed: monitor.statusName,
        threshold: "Operational",
        message: `Monitor "${monitor.name}" is in non-operational state "${monitor.statusName}".`,
      });
      penalty += 35;
    }
  }

  return { breaches, penalty };
}

export function evaluateSingleServiceTelemetry(data: {
  spans: ServiceSpanHealthSnapshot;
  exceptionCount: number;
  maxErrorRatePercent: number;
  maxP99LatencyMs?: number | undefined;
  maxExceptionRatePercent?: number | undefined;
}): {
  hasTelemetryData: boolean;
  errorRatePercent: number | null;
  exceptionRatePercent: number | null;
  breaches: Array<ProductionHealthBreach>;
  penalty: number;
} {
  const { spans, exceptionCount } = data;

  if (spans.totalSpans <= 0) {
    return {
      hasTelemetryData: false,
      errorRatePercent: null,
      exceptionRatePercent: null,
      breaches: [],
      penalty: 0,
    };
  }

  const errorRatePercent: number = roundTo(
    (spans.errorSpans / spans.totalSpans) * 100,
    4,
  );
  const exceptionRatePercent: number = roundTo(
    (exceptionCount / spans.totalSpans) * 100,
    4,
  );
  const breaches: Array<ProductionHealthBreach> = [];
  let penalty: number = 0;

  if (errorRatePercent > data.maxErrorRatePercent) {
    breaches.push({
      kind: "error_rate",
      metric: "error_rate_percent",
      observed: errorRatePercent,
      threshold: data.maxErrorRatePercent,
      message: `Span error rate ${roundTo(errorRatePercent, 2)}% exceeds maximum ${data.maxErrorRatePercent}% (${spans.errorSpans}/${spans.totalSpans} spans).`,
    });
    const overageRatio: number =
      data.maxErrorRatePercent > 0
        ? (errorRatePercent - data.maxErrorRatePercent) /
          data.maxErrorRatePercent
        : 1;
    penalty += Math.min(60, Math.max(35, Math.round(35 + overageRatio * 20)));
  }

  if (
    data.maxP99LatencyMs !== undefined &&
    spans.p99LatencyMs !== null &&
    spans.p99LatencyMs > data.maxP99LatencyMs
  ) {
    const observedP99: number = roundTo(spans.p99LatencyMs, 2);
    breaches.push({
      kind: "p99_latency",
      metric: "p99_latency_ms",
      observed: observedP99,
      threshold: data.maxP99LatencyMs,
      message: `Span p99 latency ${observedP99}ms exceeds maximum ${data.maxP99LatencyMs}ms.`,
    });
    penalty += 30;
  }

  if (
    data.maxExceptionRatePercent !== undefined &&
    exceptionRatePercent > data.maxExceptionRatePercent
  ) {
    breaches.push({
      kind: "exception_rate",
      metric: "exception_rate_percent",
      observed: exceptionRatePercent,
      threshold: data.maxExceptionRatePercent,
      message: `Exception rate ${roundTo(exceptionRatePercent, 2)}% exceeds maximum ${data.maxExceptionRatePercent}% (${exceptionCount} exceptions across ${spans.totalSpans} spans).`,
    });
    penalty += 30;
  }

  return {
    hasTelemetryData: true,
    errorRatePercent,
    exceptionRatePercent,
    breaches,
    penalty,
  };
}

export default class ProductionHealthVerifier {
  private static readonly defaultReader: ProductionHealthReader =
    new DefaultProductionHealthReader();

  /*
   * A verification's settings, checked before anything is read: a bad one
   * is refused with a BadDataException. verify checks them first, and
   * VerifyProductionHealth checks them before it reads anything, so a
   * refusal of what a step was given is told apart from a read that failed
   * (#13481).
   */
  public static checkSettings(
    request: ProductionHealthSettingsRequest,
  ): ProductionHealthSettings {
    const windowMinutes: number =
      request.windowMinutes ?? DEFAULT_PRODUCTION_VERIFY_WINDOW_MINUTES;

    if (
      !Number.isInteger(windowMinutes) ||
      windowMinutes < MIN_PRODUCTION_VERIFY_WINDOW_MINUTES ||
      windowMinutes > MAX_PRODUCTION_VERIFY_WINDOW_MINUTES
    ) {
      throw new BadDataException(
        `Window (Minutes) must be a whole number between ${MIN_PRODUCTION_VERIFY_WINDOW_MINUTES} and ${MAX_PRODUCTION_VERIFY_WINDOW_MINUTES}.`,
      );
    }

    const baselineVersion: string = (request.baselineVersion || "").trim();
    const canaryVersion: string = (request.canaryVersion || "").trim();
    const hasBaseline: boolean = Boolean(baselineVersion);
    const hasCanary: boolean = Boolean(canaryVersion);

    if (hasBaseline !== hasCanary) {
      throw new BadDataException(
        "Provide both Baseline Version and Canary Version for canary cohort comparison, or leave both empty for single-service health verification.",
      );
    }

    if (hasBaseline && hasCanary) {
      if (
        baselineVersion.length > SLO_RELEASE_CHECK_MAX_VERSION_LENGTH ||
        canaryVersion.length > SLO_RELEASE_CHECK_MAX_VERSION_LENGTH
      ) {
        throw new BadDataException(
          `Version strings must be at most ${SLO_RELEASE_CHECK_MAX_VERSION_LENGTH} characters.`,
        );
      }

      if (baselineVersion === canaryVersion) {
        throw new BadDataException(
          "Baseline Version and Canary Version must be different versions.",
        );
      }
    }

    const maxErrorRatePercent: number =
      request.maxErrorRatePercent ??
      DEFAULT_PRODUCTION_VERIFY_MAX_ERROR_RATE_PERCENT;

    if (
      !Number.isFinite(maxErrorRatePercent) ||
      maxErrorRatePercent < 0 ||
      maxErrorRatePercent > 100
    ) {
      throw new BadDataException(
        "Max Error Rate (%) must be between 0 and 100.",
      );
    }

    if (
      request.maxP99LatencyMs !== undefined &&
      (!Number.isFinite(request.maxP99LatencyMs) ||
        request.maxP99LatencyMs <= 0)
    ) {
      throw new BadDataException(
        "Max P99 Latency (ms) must be a number greater than 0.",
      );
    }

    if (
      request.maxExceptionRatePercent !== undefined &&
      (!Number.isFinite(request.maxExceptionRatePercent) ||
        request.maxExceptionRatePercent < 0 ||
        request.maxExceptionRatePercent > 100)
    ) {
      throw new BadDataException(
        "Max Exception Rate (%) must be between 0 and 100.",
      );
    }

    const maxSloBurnRate: number =
      request.maxSloBurnRate ?? DEFAULT_PRODUCTION_VERIFY_MAX_SLO_BURN_RATE;

    if (!Number.isFinite(maxSloBurnRate) || maxSloBurnRate <= 0) {
      throw new BadDataException(
        "Max SLO Burn Rate must be a number greater than 0.",
      );
    }

    const checkSlos: boolean = request.checkSlos === true;
    const checkMonitors: boolean = request.checkMonitors === true;
    const allowInsufficientData: boolean =
      request.allowInsufficientData === true;

    return {
      mode: getProductionHealthMode({ baselineVersion, canaryVersion }),
      windowMinutes,
      baselineVersion,
      canaryVersion,
      maxErrorRatePercent,
      maxSloBurnRate,
      checkSlos,
      checkMonitors,
      allowInsufficientData,
    };
  }

  public static async verify(
    request: ProductionHealthVerifyRequest,
    deps?: {
      reader?: ProductionHealthReader | undefined;
      canaryReader?: CanaryTelemetryReader | undefined;
    },
  ): Promise<ProductionHealthVerifyResult> {
    const reader: ProductionHealthReader =
      deps?.reader || ProductionHealthVerifier.defaultReader;
    const now: Date = request.now || OneUptimeDate.getCurrentDate();
    const {
      mode,
      windowMinutes,
      baselineVersion,
      canaryVersion,
      maxErrorRatePercent,
      maxSloBurnRate,
      checkSlos,
      checkMonitors,
      allowInsufficientData,
    }: ProductionHealthSettings =
      ProductionHealthVerifier.checkSettings(request);

    // Tenant boundary guard: ensure service exists in the workflow's project before querying any telemetry.
    const verifiedService: VerifiedServiceSummary | null =
      await reader.verifyServiceInProject({
        projectId: request.projectId,
        serviceId: request.serviceId,
        props: request.props,
      });

    if (!verifiedService) {
      const message: string = `Service ${request.serviceId.toString()} was not found in this project.`;

      return {
        isHealthy: false,
        healthScore: 0,
        verdict: ProductionHealthVerdict.Error,
        mode,
        summary: message,
        breaches: [
          {
            kind: "validation_error",
            metric: "service_id",
            observed: request.serviceId.toString(),
            message,
          },
        ],
        metrics: {
          projectId: request.projectId.toString(),
          serviceId: request.serviceId.toString(),
          windowMinutes,
        },
      };
    }

    const endTime: Date = now;
    const startTime: Date = new Date(
      endTime.getTime() - windowMinutes * 60 * 1000,
    );

    const [sloSnapshots, monitorSnapshots]: [
      Array<ServiceSloHealthSnapshot>,
      Array<ServiceMonitorHealthSnapshot>,
    ] = await Promise.all([
      checkSlos
        ? reader.readServiceSloHealth({
            projectId: request.projectId,
            serviceId: request.serviceId,
            windowMinutes,
            now,
            props: request.props,
          })
        : Promise.resolve([]),
      checkMonitors
        ? reader.readServiceMonitorHealth({
            projectId: request.projectId,
            serviceId: request.serviceId,
            props: request.props,
          })
        : Promise.resolve([]),
    ]);

    const sloEval: {
      breaches: Array<ProductionHealthBreach>;
      penalty: number;
    } = evaluateSloSnapshots({ slos: sloSnapshots, maxSloBurnRate });
    const monitorEval: {
      breaches: Array<ProductionHealthBreach>;
      penalty: number;
    } = evaluateMonitorSnapshots(monitorSnapshots);

    if (mode === ProductionHealthMode.Canary) {
      const report: CanaryEvaluationReport =
        await CanaryEvaluationService.evaluate(
          {
            projectId: request.projectId,
            serviceId: request.serviceId,
            baselineVersion,
            canaryVersion,
            startTime,
            endTime,
          },
          deps?.canaryReader,
        );

      const breaches: Array<ProductionHealthBreach> = [
        ...sloEval.breaches,
        ...monitorEval.breaches,
      ];

      const degradedMetrics: Array<CanaryMetricEvaluation> =
        report.analysis.metrics.filter(
          (metric: CanaryMetricEvaluation): boolean => {
            return metric.status === CanaryMetricStatus.Degraded;
          },
        );

      if (report.analysis.verdict === CanaryVerdict.Fail) {
        if (degradedMetrics.length > 0) {
          for (const metric of degradedMetrics) {
            breaches.push({
              kind: "canary_regression",
              metric: metric.id,
              message: metric.explanation,
            });
          }
        } else {
          breaches.push({
            kind: "canary_regression",
            metric: "canary_score",
            observed: report.analysis.score,
            threshold: report.analysis.passThreshold,
            message: report.analysis.summary,
          });
        }
      } else if (report.analysis.verdict === CanaryVerdict.Marginal) {
        breaches.push({
          kind: "canary_marginal",
          metric: "canary_score",
          observed: report.analysis.score,
          threshold: report.analysis.passThreshold,
          message: `Canary score ${report.analysis.score} is marginal (below pass threshold ${report.analysis.passThreshold}). ${report.analysis.summary}`,
        });
      }

      const isCanaryInsufficient: boolean =
        report.analysis.verdict === CanaryVerdict.InsufficientData;

      if (isCanaryInsufficient && !allowInsufficientData) {
        breaches.push({
          kind: "insufficient_data",
          metric: "canary_traffic",
          message: `Insufficient telemetry for canary comparison between "${baselineVersion}" and "${canaryVersion}": ${report.analysis.summary}`,
        });
      }

      const baseScore: number = isCanaryInsufficient
        ? allowInsufficientData
          ? 100
          : 0
        : report.analysis.score;
      const healthScore: number = clampScore(
        baseScore - sloEval.penalty - monitorEval.penalty,
      );

      let verdict: ProductionHealthVerdict;
      let isHealthy: boolean;

      if (
        isCanaryInsufficient &&
        sloEval.breaches.length === 0 &&
        monitorEval.breaches.length === 0
      ) {
        verdict = ProductionHealthVerdict.InsufficientData;
        isHealthy = allowInsufficientData;
      } else if (breaches.length > 0) {
        verdict = ProductionHealthVerdict.Regressed;
        isHealthy = false;
      } else {
        verdict = ProductionHealthVerdict.Healthy;
        isHealthy = true;
      }

      const summary: string = isHealthy
        ? isCanaryInsufficient
          ? `Insufficient canary telemetry for ${verifiedService.name} (${baselineVersion} vs ${canaryVersion}) over the last ${windowMinutes}m; continuing as healthy because Allow Insufficient Data is enabled.`
          : `Service ${verifiedService.name} canary ${canaryVersion} passed against baseline ${baselineVersion} (score ${healthScore}/100) over the last ${windowMinutes}m.`
        : `Service ${verifiedService.name} failed verification (${breaches.length} issue${breaches.length === 1 ? "" : "s"}): ${breaches
            .map((b: ProductionHealthBreach): string => {
              return b.message;
            })
            .join(" ")}`;

      return {
        isHealthy,
        healthScore,
        verdict,
        mode,
        summary,
        breaches,
        metrics: {
          serviceId: verifiedService.serviceId,
          serviceName: verifiedService.name,
          windowMinutes,
          startTime: startTime.toISOString(),
          endTime: endTime.toISOString(),
          canary: {
            baselineVersion,
            canaryVersion,
            verdict: report.analysis.verdict,
            score: report.analysis.score,
            passThreshold: report.analysis.passThreshold,
            criticalFailures: report.analysis.criticalFailures,
            insufficientCriticalMetrics:
              report.analysis.insufficientCriticalMetrics,
            cohortTraffic: report.cohortTraffic as unknown as JSONObject,
            summary: report.analysis.summary,
          },
          slosChecked: sloSnapshots.length,
          monitorsChecked: monitorSnapshots.length,
        },
      };
    }

    // Single-service live production health verification.
    const [spanSnapshot, exceptionCount]: [ServiceSpanHealthSnapshot, number] =
      await Promise.all([
        reader.readServiceSpanHealth({
          projectId: request.projectId,
          serviceId: request.serviceId,
          startTime,
          endTime,
        }),
        reader.readServiceExceptionCount({
          projectId: request.projectId,
          serviceId: request.serviceId,
          startTime,
          endTime,
        }),
      ]);

    const telemetryEval: {
      hasTelemetryData: boolean;
      errorRatePercent: number | null;
      exceptionRatePercent: number | null;
      breaches: Array<ProductionHealthBreach>;
      penalty: number;
    } = evaluateSingleServiceTelemetry({
      spans: spanSnapshot,
      exceptionCount,
      maxErrorRatePercent,
      maxP99LatencyMs: request.maxP99LatencyMs,
      maxExceptionRatePercent: request.maxExceptionRatePercent,
    });

    const hasAnySignal: boolean =
      telemetryEval.hasTelemetryData ||
      sloSnapshots.length > 0 ||
      monitorSnapshots.length > 0;

    const breaches: Array<ProductionHealthBreach> = [
      ...telemetryEval.breaches,
      ...sloEval.breaches,
      ...monitorEval.breaches,
    ];

    if (!hasAnySignal) {
      const insufficientMsg: string = `No span telemetry${checkSlos ? ", active SLOs" : ""}${checkMonitors ? ", or active monitors" : ""} found for service ${verifiedService.name} in the last ${windowMinutes}m.`;

      if (!allowInsufficientData) {
        breaches.push({
          kind: "insufficient_data",
          metric: "spans",
          observed: 0,
          threshold: 1,
          message: insufficientMsg,
        });
      }

      return {
        isHealthy: allowInsufficientData,
        healthScore: allowInsufficientData ? 100 : 0,
        verdict: ProductionHealthVerdict.InsufficientData,
        mode,
        summary: allowInsufficientData
          ? `${insufficientMsg} Continuing on Healthy because Allow Insufficient Data is enabled.`
          : `${insufficientMsg} Failing closed to Regressed.`,
        breaches,
        metrics: {
          serviceId: verifiedService.serviceId,
          serviceName: verifiedService.name,
          windowMinutes,
          startTime: startTime.toISOString(),
          endTime: endTime.toISOString(),
          totalSpans: spanSnapshot.totalSpans,
          errorSpans: spanSnapshot.errorSpans,
          errorRatePercent: null,
          p50LatencyMs: null,
          p95LatencyMs: null,
          p99LatencyMs: null,
          exceptionCount,
          exceptionRatePercent: null,
          slosChecked: sloSnapshots.length,
          monitorsChecked: monitorSnapshots.length,
        },
      };
    }

    const healthScore: number = clampScore(
      100 - telemetryEval.penalty - sloEval.penalty - monitorEval.penalty,
    );
    const isHealthy: boolean = breaches.length === 0;
    const verdict: ProductionHealthVerdict = isHealthy
      ? ProductionHealthVerdict.Healthy
      : ProductionHealthVerdict.Regressed;

    const healthyDetails: Array<string> = [];

    if (telemetryEval.hasTelemetryData) {
      healthyDetails.push(
        `${spanSnapshot.totalSpans} spans (${roundTo(telemetryEval.errorRatePercent ?? 0, 2)}% error rate${
          spanSnapshot.p99LatencyMs !== null
            ? `, p99 ${roundTo(spanSnapshot.p99LatencyMs, 1)}ms`
            : ""
        })`,
      );
    }

    if (sloSnapshots.length > 0) {
      healthyDetails.push(
        `${sloSnapshots.length} SLO${sloSnapshots.length === 1 ? "" : "s"} healthy`,
      );
    }

    if (monitorSnapshots.length > 0) {
      healthyDetails.push(
        `${monitorSnapshots.length} monitor${monitorSnapshots.length === 1 ? "" : "s"} operational`,
      );
    }

    const summary: string = isHealthy
      ? `Service ${verifiedService.name} is healthy over the last ${windowMinutes}m (score ${healthScore}/100): ${healthyDetails.join(", ")}.`
      : `Service ${verifiedService.name} regressed over the last ${windowMinutes}m (score ${healthScore}/100): ${breaches
          .map((b: ProductionHealthBreach): string => {
            return b.message;
          })
          .join(" ")}`;

    return {
      isHealthy,
      healthScore,
      verdict,
      mode,
      summary,
      breaches,
      metrics: {
        serviceId: verifiedService.serviceId,
        serviceName: verifiedService.name,
        windowMinutes,
        startTime: startTime.toISOString(),
        endTime: endTime.toISOString(),
        totalSpans: spanSnapshot.totalSpans,
        errorSpans: spanSnapshot.errorSpans,
        errorRatePercent: telemetryEval.errorRatePercent,
        p50LatencyMs:
          spanSnapshot.p50LatencyMs !== null
            ? roundTo(spanSnapshot.p50LatencyMs, 2)
            : null,
        p95LatencyMs:
          spanSnapshot.p95LatencyMs !== null
            ? roundTo(spanSnapshot.p95LatencyMs, 2)
            : null,
        p99LatencyMs:
          spanSnapshot.p99LatencyMs !== null
            ? roundTo(spanSnapshot.p99LatencyMs, 2)
            : null,
        exceptionCount,
        exceptionRatePercent: telemetryEval.exceptionRatePercent,
        slosChecked: sloSnapshots.length,
        monitorsChecked: monitorSnapshots.length,
      },
    };
  }
}
