import Alert from "../../../Models/DatabaseModels/Alert";
import AutoRemediationSuggestion from "../../../Models/DatabaseModels/AutoRemediationSuggestion";
import Incident from "../../../Models/DatabaseModels/Incident";
import RunbookExecution from "../../../Models/DatabaseModels/RunbookExecution";
import Service from "../../../Models/DatabaseModels/Service";
import ServiceLevelObjective from "../../../Models/DatabaseModels/ServiceLevelObjective";
import ServiceLevelObjectiveBurnRateRule from "../../../Models/DatabaseModels/ServiceLevelObjectiveBurnRateRule";
import AnalyticsTableName from "../../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../../Types/AnalyticsDatabase/TableColumnType";
import {
  AiRemediationCommand,
  AiRemediationCommandPlan,
} from "../../../Types/AutoRemediation/AiRemediationCommandPlan";
import AutoRemediationSuggestionType from "../../../Types/AutoRemediation/AutoRemediationSuggestionType";
import {
  ExternalMcpToolCall,
  ExternalMcpToolCallPlan,
  ExternalMcpToolCallPlanUtil,
} from "../../../Types/AutoRemediation/ExternalMcpToolCallPlan";
import {
  MAX_TELEMETRY_VERIFICATION_SERVICES,
  MAX_TELEMETRY_VERIFICATION_SLOS,
  ServiceTelemetrySnapshot,
  SloVerificationSnapshot,
  TelemetryVerificationBaseline,
  TelemetryVerificationBaselineUtil,
  TelemetryVerificationSignalKind,
} from "../../../Types/AutoRemediation/TelemetryVerificationBaseline";
import Includes from "../../../Types/BaseDatabase/Includes";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import SloHistoryMetricName from "../../../Types/ServiceLevelObjective/SloHistoryMetricName";
import SloStatus, {
  isSloUnmeasuredStatus,
} from "../../../Types/ServiceLevelObjective/SloStatus";
import {
  canSloFireBurnRateRules,
  isBurnRateRuleFiring,
} from "../../../Utils/Slo/SloBurnRateRuleState";
import { isComparedWithCurrentBurnRate } from "../../../Utils/Slo/SloEvaluation";
import AlertService from "../../Services/AlertService";
import {
  DbJSONResponse,
  Results,
} from "../../Services/AnalyticsDatabaseService";
import AutoRemediationSuggestionService from "../../Services/AutoRemediationSuggestionService";
import ExceptionInstanceService, {
  EXCEPTION_ORIGINALS_SQL,
} from "../../Services/ExceptionInstanceService";
import IncidentService from "../../Services/IncidentService";
import ServiceLevelObjectiveBurnRateRuleService from "../../Services/ServiceLevelObjectiveBurnRateRuleService";
import ServiceLevelObjectiveService from "../../Services/ServiceLevelObjectiveService";
import SloHistoryService from "../../Services/SloHistoryService";
import TraceAggregationService, {
  TraceAnalyticsTableRow,
} from "../../Services/TraceAggregationService";
import QueryHelper from "../../Types/Database/QueryHelper";
import { getQuerySettings } from "../AnalyticsDatabase/QuerySettingsHelper";
import { SQL, Statement } from "../AnalyticsDatabase/Statement";
import logger from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import TelemetryReadScopeUtil from "../Telemetry/TelemetryReadScope";
import CommandPlanExecutor from "./CommandPlanExecutor";

/*
 * Telemetry- and SLO-backed recovery verification for monitor-less
 * auto-remediations (issue #13183).
 *
 * When an incident or alert has no attached Monitor (raised from logs,
 * traces, exceptions, SLO burn-rate rules, or external webhooks),
 * RemediationVerifier delegates recovery verification here instead of
 * settling Skipped immediately:
 *
 *   1. Service telemetry strategy: compares linked Service span error rate,
 *      p99 latency, and exception rate over the post-remediation window
 *      against the pre-remediation baseline.
 *   2. SLO strategy: compares linked ServiceLevelObjective burn rate, firing
 *      burn-rate rules, and budget status against the pre-remediation baseline.
 *   3. Fail-closed fallback: when neither linked monitors nor linked
 *      services/SLOs (or sufficient baseline/post-remediation signal) exist,
 *      returns InsufficientSignal / null so RemediationVerifier waits inside
 *      the window (when waiting can help) or settles Skipped cleanly.
 *
 * Pure verdict functions are exported alongside the server readers so every
 * threshold and edge case is pinned by deterministic unit tests.
 */

export enum TelemetryVerificationVerdictStatus {
  Recovered = "Recovered",
  StillDegraded = "StillDegraded",
  InsufficientSignal = "InsufficientSignal",
}

export interface TelemetryVerificationThresholds {
  // Default pre-remediation lookback window for service telemetry baselines.
  readonly preWindowMinutes: number;
  // Lookback window in SloHistory when computing an SLO baseline on demand.
  readonly sloHistoryLookbackMinutes: number;
  // Minimum post-remediation observation time before trusting a quiet exception window.
  readonly minPostWindowMinutes: number;
  // Minimum span count required in a window before trusting span error rate or p99.
  readonly minSpanCount: number;
  // Minimum baseline span error rate (0..1) and error span count to treat as degraded.
  readonly minDegradedErrorRate: number;
  readonly minDegradedErrorSpanCount: number;
  // Minimum relative error-rate drop required for recovery (0.5 => <= 50% of baseline).
  readonly minErrorRateRelativeDrop: number;
  // Maximum absolute span error rate (0..1) still considered recovered.
  readonly maxRecoveredErrorRate: number;
  // Minimum baseline exception occurrences to treat exceptions as degraded.
  readonly minDegradedExceptionCount: number;
  // Minimum relative exception-rate drop required for recovery (0.5 => <= 50% of baseline).
  readonly minExceptionRateRelativeDrop: number;
  // Minimum absolute exception rate/min for a newly introduced exception regression.
  readonly minRegressionExceptionRatePerMinute: number;
  // Minimum baseline p99 latency (ms) to treat latency as degraded.
  readonly minDegradedP99Ms: number;
  // Minimum relative p99 latency drop required for recovery (0.3 => <= 70% of baseline).
  readonly minP99RelativeDrop: number;
  // Default SLO burn-rate threshold when no comparable burn-rate rule exists.
  readonly defaultSloBurnRateThreshold: number;
  // Burn rate at or below this is considered healthy (1x = steady error budget pace).
  readonly maxHealthySloBurnRate: number;
  // Relative burn-rate drop required when settling below a high rule threshold.
  readonly minSloBurnRateRelativeDrop: number;
}

export const DEFAULT_TELEMETRY_VERIFICATION_THRESHOLDS: TelemetryVerificationThresholds =
  {
    preWindowMinutes: 15,
    sloHistoryLookbackMinutes: 30,
    minPostWindowMinutes: 2,
    minSpanCount: 20,
    minDegradedErrorRate: 0.02,
    minDegradedErrorSpanCount: 2,
    minErrorRateRelativeDrop: 0.5,
    maxRecoveredErrorRate: 0.02,
    minDegradedExceptionCount: 3,
    minExceptionRateRelativeDrop: 0.5,
    minRegressionExceptionRatePerMinute: 1,
    minDegradedP99Ms: 500,
    minP99RelativeDrop: 0.3,
    defaultSloBurnRateThreshold: 1.0,
    maxHealthySloBurnRate: 1.0,
    minSloBurnRateRelativeDrop: 0.5,
  };

export interface TelemetryVerificationEvaluation {
  status: TelemetryVerificationVerdictStatus;
  signalKind?: TelemetryVerificationSignalKind | undefined;
  // True when waiting longer inside the verification window may yield enough signal.
  canWait: boolean;
  summary: string;
  // Populated when this evaluation captured a fresh baseline that callers may persist.
  capturedBaseline?: TelemetryVerificationBaseline | undefined;
}

export interface LinkedEntityRef {
  id: ObjectID;
  name?: string | undefined;
}

export interface SubjectLinkedSignals {
  services: Array<LinkedEntityRef>;
  slos: Array<LinkedEntityRef>;
}

export interface RemediationTimeAnchors {
  // End of pre-remediation baseline window (when remediation started).
  executedAt: Date;
  // Start of post-remediation measurement window (when remediation finished, >= executedAt).
  postWindowStart: Date;
}

// ClickHouse query timeout in seconds (fail-closed via timeoutOverflowMode: "throw").
const CLICKHOUSE_READ_TIMEOUT_SECONDS: number = 30;

// Maximum burn-rate rules fetched across all capped SLOs of one subject.
const MAX_BURN_RATE_RULES_READ: number = MAX_TELEMETRY_VERIFICATION_SLOS * 20;

// Default verification window length used when computing executedAt from deadline alone.
const FALLBACK_VERIFICATION_WINDOW_MINUTES: number = 10;

function normalizeId(id: string | ObjectID): string {
  return id.toString().trim().toLowerCase();
}

function parseValidDate(value: Date | string | undefined | null): Date | null {
  if (!value) {
    return null;
  }

  const parsed: Date = value instanceof Date ? value : new Date(value);

  return Number.isFinite(parsed.getTime()) ? parsed : null;
}

function windowDurationMinutes(startIso: string, endIso: string): number {
  const startMs: number = new Date(startIso).getTime();
  const endMs: number = new Date(endIso).getTime();

  if (
    !Number.isFinite(startMs) ||
    !Number.isFinite(endMs) ||
    endMs <= startMs
  ) {
    return 0;
  }

  return (endMs - startMs) / (60 * 1000);
}

function formatPercent(fraction: number): string {
  return `${(Math.max(0, fraction) * 100).toFixed(1)}%`;
}

function formatRatePerMinute(rate: number): string {
  return `${Math.max(0, rate).toFixed(1)}/min`;
}

function formatLatencyMs(ms: number): string {
  return `${Math.round(Math.max(0, ms))}ms`;
}

function formatBurnRate(rate: number): string {
  return `${Math.max(0, rate).toFixed(1)}x`;
}

function labelService(snapshot: ServiceTelemetrySnapshot): string {
  return snapshot.serviceName
    ? `service "${snapshot.serviceName}"`
    : `service ${snapshot.serviceId}`;
}

function labelSlo(snapshot: SloVerificationSnapshot): string {
  return snapshot.sloName
    ? `SLO "${snapshot.sloName}"`
    : `SLO ${snapshot.sloId}`;
}

function resolveThresholds(
  overrides?: Partial<TelemetryVerificationThresholds>,
): TelemetryVerificationThresholds {
  if (!overrides) {
    return DEFAULT_TELEMETRY_VERIFICATION_THRESHOLDS;
  }

  return {
    ...DEFAULT_TELEMETRY_VERIFICATION_THRESHOLDS,
    ...overrides,
  };
}

function earliestDate(dates: Array<Date | null>): Date | null {
  let earliest: Date | null = null;

  for (const date of dates) {
    if (!date) {
      continue;
    }

    if (!earliest || date.getTime() < earliest.getTime()) {
      earliest = date;
    }
  }

  return earliest;
}

function latestDate(dates: Array<Date | null>): Date | null {
  let latest: Date | null = null;

  for (const date of dates) {
    if (!date) {
      continue;
    }

    if (!latest || date.getTime() > latest.getTime()) {
      latest = date;
    }
  }

  return latest;
}

/*
 * Resolves the two timestamps separating pre-remediation baseline from
 * post-remediation recovery measurement:
 *   - executedAt: when remediation began (end of pre-remediation baseline).
 *   - postWindowStart: when remediation finished (start of post window,
 *     clamped to >= executedAt so transitional restart noise is excluded).
 */
export function resolveRemediationTimeAnchors(data: {
  suggestion: AutoRemediationSuggestion;
  commandPlan?: AiRemediationCommandPlan | null | undefined;
  mcpToolCallPlan?: ExternalMcpToolCallPlan | null | undefined;
  runbookExecution?: RunbookExecution | null | undefined;
  storedBaseline?: TelemetryVerificationBaseline | undefined;
  now: Date;
}): RemediationTimeAnchors {
  const baselineExecutedAt: Date | null = parseValidDate(
    data.storedBaseline?.executedAt,
  );

  let startedAt: Date | null = null;
  let completedAt: Date | null = null;

  if (data.commandPlan) {
    const commandStarts: Array<Date | null> = data.commandPlan.commands.map(
      (command: AiRemediationCommand): Date | null => {
        return parseValidDate(command.execution?.startedAt);
      },
    );
    const commandEnds: Array<Date | null> = data.commandPlan.commands.map(
      (command: AiRemediationCommand): Date | null => {
        return parseValidDate(command.execution?.completedAt);
      },
    );

    startedAt =
      parseValidDate(data.commandPlan.executionStartedAt) ||
      earliestDate(commandStarts);
    completedAt =
      parseValidDate(data.commandPlan.executionCompletedAt) ||
      latestDate(commandEnds);
  } else if (data.mcpToolCallPlan) {
    const callStarts: Array<Date | null> = data.mcpToolCallPlan.calls.map(
      (call: ExternalMcpToolCall): Date | null => {
        return parseValidDate(call.startedAt);
      },
    );
    const callEnds: Array<Date | null> = data.mcpToolCallPlan.calls.map(
      (call: ExternalMcpToolCall): Date | null => {
        return parseValidDate(call.completedAt);
      },
    );

    startedAt = earliestDate(callStarts);
    completedAt = latestDate(callEnds);
  } else if (data.runbookExecution) {
    startedAt = parseValidDate(data.runbookExecution.startedAt);
    completedAt = parseValidDate(data.runbookExecution.completedAt);
  }

  const approvedAt: Date | null = parseValidDate(data.suggestion.approvedAt);
  const createdAt: Date | null = parseValidDate(data.suggestion.createdAt);
  const deadlineAt: Date | null = parseValidDate(
    data.suggestion.verificationDeadlineAt,
  );
  const windowMinutes: number =
    typeof data.suggestion.verificationWindowMinutes === "number" &&
    Number.isFinite(data.suggestion.verificationWindowMinutes) &&
    data.suggestion.verificationWindowMinutes > 0
      ? data.suggestion.verificationWindowMinutes
      : FALLBACK_VERIFICATION_WINDOW_MINUTES;

  const inferredFromDeadline: Date | null = deadlineAt
    ? OneUptimeDate.addRemoveMinutes(deadlineAt, -windowMinutes)
    : null;

  const fallbackNowMinusPre: Date = OneUptimeDate.addRemoveMinutes(
    data.now,
    -DEFAULT_TELEMETRY_VERIFICATION_THRESHOLDS.preWindowMinutes,
  );

  const executedAt: Date =
    baselineExecutedAt ||
    startedAt ||
    completedAt ||
    approvedAt ||
    inferredFromDeadline ||
    createdAt ||
    fallbackNowMinusPre;

  const postWindowStart: Date =
    completedAt && completedAt.getTime() >= executedAt.getTime()
      ? completedAt
      : executedAt;

  return {
    executedAt,
    postWindowStart,
  };
}

/*
 * Pure evaluator for Service telemetry recovery (span error rate, exception
 * rate, and p99 latency) comparing post-remediation snapshots against the
 * pre-remediation baseline.
 *
 * Fail-closed guarantees:
 *   - Never verifies if no baseline metric was degraded (prevents false
 *     positives on services with healthy spans / unrelated webhook alerts).
 *   - Never verifies error rate or p99 on insufficient post-remediation span
 *     volume (a crashed service emitting 0 spans must not verify as recovered).
 *   - Never verifies exception quietness on a traced service whose traffic
 *     vanished, nor before minPostWindowMinutes have elapsed.
 *   - Catches cross-signal regressions (e.g. a fix that lowers p99 latency by
 *     returning fast 500 errors or throwing new exceptions).
 */
export function evaluateServiceTelemetryRecovery(data: {
  baseline: Array<ServiceTelemetrySnapshot>;
  current: Array<ServiceTelemetrySnapshot>;
  thresholds?: Partial<TelemetryVerificationThresholds> | undefined;
}): TelemetryVerificationEvaluation {
  const t: TelemetryVerificationThresholds = resolveThresholds(data.thresholds);

  if (data.baseline.length === 0) {
    return {
      status: TelemetryVerificationVerdictStatus.InsufficientSignal,
      signalKind: TelemetryVerificationSignalKind.ServiceTelemetry,
      canWait: false,
      summary: "No linked services with telemetry baseline.",
    };
  }

  const currentById: Map<string, ServiceTelemetrySnapshot> = new Map<
    string,
    ServiceTelemetrySnapshot
  >();

  for (const snapshot of data.current) {
    currentById.set(normalizeId(snapshot.serviceId), snapshot);
  }

  let degradedServicesCount: number = 0;
  const recoveredParts: Array<string> = [];
  const stillDegradedParts: Array<string> = [];
  const waitingParts: Array<string> = [];
  const regressionParts: Array<string> = [];

  for (const base of data.baseline) {
    const cur: ServiceTelemetrySnapshot | undefined = currentById.get(
      normalizeId(base.serviceId),
    );
    const serviceLabel: string = labelService(base);

    const baseErrorDegraded: boolean =
      base.spanCount >= t.minSpanCount &&
      base.errorRate >= t.minDegradedErrorRate &&
      base.errorSpanCount >= t.minDegradedErrorSpanCount;

    const baseExceptionDegraded: boolean =
      base.exceptionCount >= t.minDegradedExceptionCount &&
      base.exceptionRatePerMinute > 0;

    const baseLatencyDegraded: boolean =
      base.spanCount >= t.minSpanCount &&
      base.p99DurationMs >= t.minDegradedP99Ms;

    const curWindowMinutes: number = cur
      ? windowDurationMinutes(cur.windowStart, cur.windowEnd)
      : 0;

    // Cross-signal / newly introduced regression guard.
    if (cur && curWindowMinutes > 0) {
      if (
        !baseErrorDegraded &&
        cur.spanCount >= t.minSpanCount &&
        cur.errorRate >= t.minDegradedErrorRate &&
        cur.errorSpanCount >= t.minDegradedErrorSpanCount &&
        cur.errorRate > Math.max(base.errorRate * 1.5, t.minDegradedErrorRate)
      ) {
        regressionParts.push(
          `${serviceLabel} span error rate rose to ${formatPercent(
            cur.errorRate,
          )} (baseline ${formatPercent(base.errorRate)})`,
        );
      }

      if (
        !baseExceptionDegraded &&
        curWindowMinutes >= t.minPostWindowMinutes &&
        cur.exceptionCount >= t.minDegradedExceptionCount &&
        cur.exceptionRatePerMinute >
          Math.max(
            base.exceptionRatePerMinute * 2,
            t.minRegressionExceptionRatePerMinute,
          )
      ) {
        regressionParts.push(
          `${serviceLabel} exception rate rose to ${formatRatePerMinute(
            cur.exceptionRatePerMinute,
          )} (baseline ${formatRatePerMinute(base.exceptionRatePerMinute)})`,
        );
      }
    }

    if (!baseErrorDegraded && !baseExceptionDegraded && !baseLatencyDegraded) {
      continue;
    }

    degradedServicesCount++;

    if (!cur || curWindowMinutes <= 0) {
      waitingParts.push(
        `${serviceLabel} has no post-remediation telemetry window yet`,
      );
      continue;
    }

    const serviceRecoveredReasons: Array<string> = [];
    let serviceDegraded: boolean = false;
    let serviceWaiting: boolean = false;

    if (baseErrorDegraded) {
      if (cur.spanCount < t.minSpanCount) {
        serviceWaiting = true;
        waitingParts.push(
          `${serviceLabel} has only ${cur.spanCount} post-remediation span(s) (need ${t.minSpanCount})`,
        );
      } else if (
        cur.errorRate <= base.errorRate * (1 - t.minErrorRateRelativeDrop) &&
        cur.errorRate <= t.maxRecoveredErrorRate
      ) {
        serviceRecoveredReasons.push(
          `span error rate dropped from ${formatPercent(
            base.errorRate,
          )} to ${formatPercent(cur.errorRate)}`,
        );
      } else {
        serviceDegraded = true;
        stillDegradedParts.push(
          `${serviceLabel} span error rate remains ${formatPercent(
            cur.errorRate,
          )} (baseline ${formatPercent(base.errorRate)})`,
        );
      }
    }

    if (baseExceptionDegraded) {
      const recoveredThreshold: number =
        base.exceptionRatePerMinute * (1 - t.minExceptionRateRelativeDrop);

      if (
        cur.exceptionRatePerMinute > recoveredThreshold &&
        (curWindowMinutes >= t.minPostWindowMinutes ||
          (cur.exceptionCount >= t.minDegradedExceptionCount &&
            cur.exceptionRatePerMinute >= base.exceptionRatePerMinute))
      ) {
        serviceDegraded = true;
        stillDegradedParts.push(
          `${serviceLabel} exception rate remains ${formatRatePerMinute(
            cur.exceptionRatePerMinute,
          )} (baseline ${formatRatePerMinute(base.exceptionRatePerMinute)})`,
        );
      } else if (curWindowMinutes < t.minPostWindowMinutes) {
        serviceWaiting = true;
        waitingParts.push(
          `${serviceLabel} post-remediation window is under ${t.minPostWindowMinutes} minute(s)`,
        );
      } else if (
        base.spanCount >= t.minSpanCount &&
        cur.spanCount < t.minSpanCount
      ) {
        serviceWaiting = true;
        waitingParts.push(
          `${serviceLabel} has only ${cur.spanCount} post-remediation span(s) (need ${t.minSpanCount})`,
        );
      } else if (cur.exceptionRatePerMinute <= recoveredThreshold) {
        serviceRecoveredReasons.push(
          `exception rate dropped from ${formatRatePerMinute(
            base.exceptionRatePerMinute,
          )} to ${formatRatePerMinute(cur.exceptionRatePerMinute)}`,
        );
      } else {
        serviceDegraded = true;
        stillDegradedParts.push(
          `${serviceLabel} exception rate remains ${formatRatePerMinute(
            cur.exceptionRatePerMinute,
          )} (baseline ${formatRatePerMinute(base.exceptionRatePerMinute)})`,
        );
      }
    }

    if (baseLatencyDegraded) {
      const latencyIsPrimary: boolean =
        !baseErrorDegraded && !baseExceptionDegraded;

      if (latencyIsPrimary) {
        if (cur.spanCount < t.minSpanCount) {
          serviceWaiting = true;
          waitingParts.push(
            `${serviceLabel} has only ${cur.spanCount} post-remediation span(s) (need ${t.minSpanCount})`,
          );
        } else if (
          cur.p99DurationMs <=
          base.p99DurationMs * (1 - t.minP99RelativeDrop)
        ) {
          serviceRecoveredReasons.push(
            `p99 latency dropped from ${formatLatencyMs(
              base.p99DurationMs,
            )} to ${formatLatencyMs(cur.p99DurationMs)}`,
          );
        } else {
          serviceDegraded = true;
          stillDegradedParts.push(
            `${serviceLabel} p99 latency remains ${formatLatencyMs(
              cur.p99DurationMs,
            )} (baseline ${formatLatencyMs(base.p99DurationMs)})`,
          );
        }
      } else if (
        cur.spanCount >= t.minSpanCount &&
        cur.p99DurationMs > base.p99DurationMs * 1.5 &&
        cur.p99DurationMs >= t.minDegradedP99Ms
      ) {
        serviceDegraded = true;
        stillDegradedParts.push(
          `${serviceLabel} p99 latency worsened to ${formatLatencyMs(
            cur.p99DurationMs,
          )} (baseline ${formatLatencyMs(base.p99DurationMs)})`,
        );
      }
    }

    if (
      !serviceDegraded &&
      !serviceWaiting &&
      serviceRecoveredReasons.length > 0
    ) {
      recoveredParts.push(
        `${serviceLabel} (${serviceRecoveredReasons.join(", ")})`,
      );
    }
  }

  if (stillDegradedParts.length > 0 || regressionParts.length > 0) {
    const reasons: Array<string> = [...stillDegradedParts, ...regressionParts];

    return {
      status: TelemetryVerificationVerdictStatus.StillDegraded,
      signalKind: TelemetryVerificationSignalKind.ServiceTelemetry,
      canWait: false,
      summary: `Service telemetry has not recovered: ${reasons.join("; ")}.`,
    };
  }

  if (degradedServicesCount === 0) {
    return {
      status: TelemetryVerificationVerdictStatus.InsufficientSignal,
      signalKind: TelemetryVerificationSignalKind.ServiceTelemetry,
      canWait: false,
      summary:
        "Linked service telemetry showed no degraded baseline signal to verify recovery against.",
    };
  }

  if (waitingParts.length > 0) {
    return {
      status: TelemetryVerificationVerdictStatus.InsufficientSignal,
      signalKind: TelemetryVerificationSignalKind.ServiceTelemetry,
      canWait: true,
      summary: `Insufficient post-remediation telemetry volume: ${waitingParts.join("; ")}.`,
    };
  }

  return {
    status: TelemetryVerificationVerdictStatus.Recovered,
    signalKind: TelemetryVerificationSignalKind.ServiceTelemetry,
    canWait: false,
    summary: `Service telemetry recovered: ${recoveredParts.join("; ")}.`,
  };
}

interface SloDegradationFlags {
  burnDegraded: boolean;
  statusDegraded: boolean;
  ruleFiring: boolean;
  any: boolean;
}

function classifySloDegradation(
  snapshot: SloVerificationSnapshot,
  threshold: number,
): SloDegradationFlags {
  if (isSloUnmeasuredStatus(snapshot.sloStatus)) {
    return {
      burnDegraded: false,
      statusDegraded: false,
      ruleFiring: false,
      any: false,
    };
  }

  const burnDegraded: boolean =
    typeof snapshot.currentBurnRate === "number" &&
    Number.isFinite(snapshot.currentBurnRate) &&
    snapshot.currentBurnRate > 0 &&
    snapshot.currentBurnRate >= threshold;

  const statusDegraded: boolean =
    snapshot.sloStatus === SloStatus.AtRisk ||
    snapshot.sloStatus === SloStatus.BudgetExhausted;

  const ruleFiring: boolean = snapshot.hasFiringBurnRateRule === true;

  return {
    burnDegraded,
    statusDegraded,
    ruleFiring,
    any: burnDegraded || statusDegraded || ruleFiring,
  };
}

/*
 * Pure evaluator for SLO-backed recovery comparing live SLO burn rate,
 * firing burn-rate rules, and budget status against the pre-remediation
 * baseline.
 *
 * Fail-closed guarantees:
 *   - Requires a fresh post-remediation evaluation (`lastEvaluatedAt > postWindowStart`)
 *     before verifying recovery — stale pre-remediation Postgres state never verifies.
 *   - Treats unmeasured SLOs (Waiting / Misconfigured / Paused) as unverifiable.
 *   - On an active burn-rate breach, stopping the burn rate below threshold
 *     (and clearing firing burn-rate rules) verifies recovery even if the
 *     30-day rolling error budget remains exhausted from earlier downtime.
 */
export function evaluateSloRecovery(data: {
  baseline: Array<SloVerificationSnapshot>;
  current: Array<SloVerificationSnapshot>;
  postWindowStart: Date;
  thresholds?: Partial<TelemetryVerificationThresholds> | undefined;
}): TelemetryVerificationEvaluation {
  const t: TelemetryVerificationThresholds = resolveThresholds(data.thresholds);

  if (data.baseline.length === 0) {
    return {
      status: TelemetryVerificationVerdictStatus.InsufficientSignal,
      signalKind: TelemetryVerificationSignalKind.ServiceLevelObjective,
      canWait: false,
      summary: "No linked SLO baseline was found.",
    };
  }

  const currentById: Map<string, SloVerificationSnapshot> = new Map<
    string,
    SloVerificationSnapshot
  >();

  for (const snapshot of data.current) {
    currentById.set(normalizeId(snapshot.sloId), snapshot);
  }

  let degradedSlosCount: number = 0;
  const recoveredParts: Array<string> = [];
  const stillDegradedParts: Array<string> = [];
  const waitingParts: Array<string> = [];

  for (const base of data.baseline) {
    const cur: SloVerificationSnapshot | undefined = currentById.get(
      normalizeId(base.sloId),
    );
    const sloLabel: string = labelSlo(cur || base);

    const threshold: number =
      typeof base.burnRateThreshold === "number" && base.burnRateThreshold > 0
        ? base.burnRateThreshold
        : typeof cur?.burnRateThreshold === "number" &&
            cur.burnRateThreshold > 0
          ? cur.burnRateThreshold
          : t.defaultSloBurnRateThreshold;

    const baseDeg: SloDegradationFlags = classifySloDegradation(
      base,
      threshold,
    );

    if (!cur) {
      if (baseDeg.any) {
        degradedSlosCount++;
        waitingParts.push(`${sloLabel} is not currently readable`);
      }
      continue;
    }

    if (isSloUnmeasuredStatus(cur.sloStatus)) {
      continue;
    }

    const curDeg: SloDegradationFlags = classifySloDegradation(cur, threshold);
    const curEvaluatedAt: Date | null = parseValidDate(cur.lastEvaluatedAt);
    const isFresh: boolean =
      curEvaluatedAt !== null &&
      curEvaluatedAt.getTime() > data.postWindowStart.getTime();

    const provenDegradedBefore: boolean =
      baseDeg.any || cur.ruleResolvedAfterRemediation === true;

    if (!provenDegradedBefore) {
      // Even without pre-captured baseline history, an actively burning/at-risk SLO is still degraded.
      if (curDeg.any) {
        const rateDetail: string =
          typeof cur.currentBurnRate === "number"
            ? `burn rate ${formatBurnRate(cur.currentBurnRate)} (threshold ${formatBurnRate(threshold)})`
            : `status ${cur.sloStatus || "degraded"}`;

        stillDegradedParts.push(`${sloLabel} remains degraded (${rateDetail})`);
      }
      continue;
    }

    degradedSlosCount++;

    if (!isFresh) {
      waitingParts.push(
        `${sloLabel} has not been re-evaluated since remediation completed`,
      );
      continue;
    }

    if (cur.hasFiringBurnRateRule === true) {
      stillDegradedParts.push(
        `${sloLabel} still has a firing burn-rate rule${
          typeof cur.currentBurnRate === "number"
            ? ` (burn rate ${formatBurnRate(cur.currentBurnRate)})`
            : ""
        }`,
      );
      continue;
    }

    if (
      baseDeg.burnDegraded ||
      baseDeg.ruleFiring ||
      cur.ruleResolvedAfterRemediation === true
    ) {
      const curRate: number | undefined = cur.currentBurnRate;

      if (typeof curRate !== "number" || !Number.isFinite(curRate)) {
        waitingParts.push(`${sloLabel} has no current burn-rate measurement`);
        continue;
      }

      const droppedFromBaseline: boolean =
        typeof base.currentBurnRate === "number" &&
        base.currentBurnRate > 0 &&
        curRate <= base.currentBurnRate * (1 - t.minSloBurnRateRelativeDrop);

      if (
        curRate < threshold &&
        (curRate <= t.maxHealthySloBurnRate ||
          droppedFromBaseline ||
          cur.ruleResolvedAfterRemediation === true)
      ) {
        const fromText: string =
          typeof base.currentBurnRate === "number"
            ? ` from ${formatBurnRate(base.currentBurnRate)}`
            : "";

        recoveredParts.push(
          `${sloLabel} burn rate dropped${fromText} to ${formatBurnRate(
            curRate,
          )} (threshold ${formatBurnRate(threshold)})`,
        );
      } else {
        stillDegradedParts.push(
          `${sloLabel} burn rate remains ${formatBurnRate(
            curRate,
          )} (threshold ${formatBurnRate(threshold)})`,
        );
      }
      continue;
    }

    // Status-only degradation (AtRisk / BudgetExhausted without elevated burn rate).
    if (
      cur.sloStatus === SloStatus.Healthy &&
      (cur.currentBurnRate === undefined || cur.currentBurnRate < threshold)
    ) {
      recoveredParts.push(`${sloLabel} returned to Healthy`);
    } else {
      stillDegradedParts.push(
        `${sloLabel} remains ${cur.sloStatus || "degraded"}`,
      );
    }
  }

  if (stillDegradedParts.length > 0) {
    return {
      status: TelemetryVerificationVerdictStatus.StillDegraded,
      signalKind: TelemetryVerificationSignalKind.ServiceLevelObjective,
      canWait: false,
      summary: `SLO recovery not met: ${stillDegradedParts.join("; ")}.`,
    };
  }

  if (degradedSlosCount === 0) {
    return {
      status: TelemetryVerificationVerdictStatus.InsufficientSignal,
      signalKind: TelemetryVerificationSignalKind.ServiceLevelObjective,
      canWait: false,
      summary:
        "Linked SLOs showed no active burn-rate or budget degradation to verify recovery against.",
    };
  }

  if (waitingParts.length > 0) {
    return {
      status: TelemetryVerificationVerdictStatus.InsufficientSignal,
      signalKind: TelemetryVerificationSignalKind.ServiceLevelObjective,
      canWait: true,
      summary: `Waiting for fresh SLO evaluation: ${waitingParts.join("; ")}.`,
    };
  }

  return {
    status: TelemetryVerificationVerdictStatus.Recovered,
    signalKind: TelemetryVerificationSignalKind.ServiceLevelObjective,
    canWait: false,
    summary: `SLO recovered: ${recoveredParts.join("; ")}.`,
  };
}

/*
 * Combines SLO and Service telemetry evaluations fail-closed:
 *   - Any StillDegraded signal wins (every degraded signal must recover).
 *   - Any waiting InsufficientSignal holds off a Recovered verdict on the
 *     sibling signal until the waiting signal settles.
 *   - A Recovered signal paired with a non-waiting InsufficientSignal (e.g.
 *     an SLO recovered while a linked service had no span degradation) yields
 *     Recovered.
 */
export function combineVerificationEvaluations(
  sloEvaluation: TelemetryVerificationEvaluation | null,
  serviceEvaluation: TelemetryVerificationEvaluation | null,
): TelemetryVerificationEvaluation | null {
  if (!sloEvaluation && !serviceEvaluation) {
    return null;
  }

  if (!sloEvaluation) {
    return serviceEvaluation;
  }

  if (!serviceEvaluation) {
    return sloEvaluation;
  }

  if (
    sloEvaluation.status === TelemetryVerificationVerdictStatus.StillDegraded ||
    serviceEvaluation.status ===
      TelemetryVerificationVerdictStatus.StillDegraded
  ) {
    const parts: Array<string> = [];

    if (
      sloEvaluation.status === TelemetryVerificationVerdictStatus.StillDegraded
    ) {
      parts.push(sloEvaluation.summary);
    }

    if (
      serviceEvaluation.status ===
      TelemetryVerificationVerdictStatus.StillDegraded
    ) {
      parts.push(serviceEvaluation.summary);
    }

    return {
      status: TelemetryVerificationVerdictStatus.StillDegraded,
      signalKind:
        sloEvaluation.status ===
        TelemetryVerificationVerdictStatus.StillDegraded
          ? TelemetryVerificationSignalKind.ServiceLevelObjective
          : TelemetryVerificationSignalKind.ServiceTelemetry,
      canWait: false,
      summary: parts.join(" "),
    };
  }

  if (
    (sloEvaluation.status ===
      TelemetryVerificationVerdictStatus.InsufficientSignal &&
      sloEvaluation.canWait) ||
    (serviceEvaluation.status ===
      TelemetryVerificationVerdictStatus.InsufficientSignal &&
      serviceEvaluation.canWait)
  ) {
    const parts: Array<string> = [];

    if (
      sloEvaluation.status ===
        TelemetryVerificationVerdictStatus.InsufficientSignal &&
      sloEvaluation.canWait
    ) {
      parts.push(sloEvaluation.summary);
    }

    if (
      serviceEvaluation.status ===
        TelemetryVerificationVerdictStatus.InsufficientSignal &&
      serviceEvaluation.canWait
    ) {
      parts.push(serviceEvaluation.summary);
    }

    return {
      status: TelemetryVerificationVerdictStatus.InsufficientSignal,
      signalKind:
        sloEvaluation.status ===
          TelemetryVerificationVerdictStatus.InsufficientSignal &&
        sloEvaluation.canWait
          ? TelemetryVerificationSignalKind.ServiceLevelObjective
          : TelemetryVerificationSignalKind.ServiceTelemetry,
      canWait: true,
      summary: parts.join(" "),
    };
  }

  if (
    sloEvaluation.status === TelemetryVerificationVerdictStatus.Recovered &&
    serviceEvaluation.status === TelemetryVerificationVerdictStatus.Recovered
  ) {
    return {
      status: TelemetryVerificationVerdictStatus.Recovered,
      signalKind: TelemetryVerificationSignalKind.ServiceLevelObjective,
      canWait: false,
      summary: `${sloEvaluation.summary} ${serviceEvaluation.summary}`,
    };
  }

  if (sloEvaluation.status === TelemetryVerificationVerdictStatus.Recovered) {
    return sloEvaluation;
  }

  if (
    serviceEvaluation.status === TelemetryVerificationVerdictStatus.Recovered
  ) {
    return serviceEvaluation;
  }

  return {
    status: TelemetryVerificationVerdictStatus.InsufficientSignal,
    signalKind: sloEvaluation.signalKind || serviceEvaluation.signalKind,
    canWait: false,
    summary: `${sloEvaluation.summary} ${serviceEvaluation.summary}`,
  };
}

function dedupeAndCapRefs(
  items: Array<{
    id?: ObjectID | null | undefined;
    name?: string | undefined;
  }>,
  cap: number,
): Array<LinkedEntityRef> {
  const seen: Set<string> = new Set<string>();
  const result: Array<LinkedEntityRef> = [];

  for (const item of items) {
    if (!item.id) {
      continue;
    }

    const key: string = normalizeId(item.id);

    if (seen.has(key)) {
      continue;
    }

    seen.add(key);
    result.push({
      id: item.id,
      ...(item.name ? { name: item.name } : {}),
    });

    if (result.length >= cap) {
      break;
    }
  }

  return result;
}

export default class TelemetryRemediationVerifier {
  /*
   * Reads the services and SLOs linked to the suggestion's incident or alert.
   * Enforces strict project tenant isolation: a record belonging to another
   * project yields no signals.
   */
  @CaptureSpan()
  public static async readSubjectLinkedSignals(
    suggestion: AutoRemediationSuggestion,
  ): Promise<SubjectLinkedSignals> {
    if (!suggestion.projectId) {
      return { services: [], slos: [] };
    }

    const expectedProjectId: string = normalizeId(suggestion.projectId);

    if (suggestion.incidentId) {
      const incident: Incident | null = await IncidentService.findOneById({
        id: suggestion.incidentId,
        select: {
          _id: true,
          projectId: true,
          services: { _id: true, name: true },
          serviceLevelObjectives: { _id: true, name: true },
        },
        props: { isRoot: true },
      });

      if (
        !incident ||
        (incident.projectId &&
          normalizeId(incident.projectId) !== expectedProjectId)
      ) {
        return { services: [], slos: [] };
      }

      return {
        services: dedupeAndCapRefs(
          (incident.services || []).map((service: Service) => {
            return { id: service.id, name: service.name };
          }),
          MAX_TELEMETRY_VERIFICATION_SERVICES,
        ),
        slos: dedupeAndCapRefs(
          (incident.serviceLevelObjectives || []).map(
            (slo: ServiceLevelObjective) => {
              return { id: slo.id, name: slo.name };
            },
          ),
          MAX_TELEMETRY_VERIFICATION_SLOS,
        ),
      };
    }

    if (suggestion.alertId) {
      const alert: Alert | null = await AlertService.findOneById({
        id: suggestion.alertId,
        select: {
          _id: true,
          projectId: true,
          services: { _id: true, name: true },
          serviceLevelObjectives: { _id: true, name: true },
        },
        props: { isRoot: true },
      });

      if (
        !alert ||
        (alert.projectId && normalizeId(alert.projectId) !== expectedProjectId)
      ) {
        return { services: [], slos: [] };
      }

      return {
        services: dedupeAndCapRefs(
          (alert.services || []).map((service: Service) => {
            return { id: service.id, name: service.name };
          }),
          MAX_TELEMETRY_VERIFICATION_SERVICES,
        ),
        slos: dedupeAndCapRefs(
          (alert.serviceLevelObjectives || []).map(
            (slo: ServiceLevelObjective) => {
              return { id: slo.id, name: slo.name };
            },
          ),
          MAX_TELEMETRY_VERIFICATION_SLOS,
        ),
      };
    }

    return { services: [], slos: [] };
  }

  public static buildServiceExceptionCountStatement(data: {
    projectId: ObjectID;
    serviceIds: Array<ObjectID>;
    from: Date;
    to: Date;
  }): Statement {
    const statement: Statement = SQL`SELECT primaryEntityId, count() AS cnt FROM ${AnalyticsTableName.ExceptionInstance} WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: data.projectId,
    }} AND time >= ${{
      type: TableColumnType.Date,
      value: data.from,
    }} AND time <= ${{
      type: TableColumnType.Date,
      value: data.to,
    }} AND retentionDate >= now()`;

    statement.append(` AND ${EXCEPTION_ORIGINALS_SQL}`);

    TelemetryReadScopeUtil.appendServiceFilter(statement, {
      serviceIds: data.serviceIds,
    });

    statement.append(" GROUP BY primaryEntityId");
    statement.append(
      getQuerySettings({
        maxExecutionTimeInSeconds: CLICKHOUSE_READ_TIMEOUT_SECONDS,
        timeoutOverflowMode: "throw",
        boundScanMemory: true,
      }),
    );

    return statement;
  }

  public static buildSloHistoryBaselineStatement(data: {
    projectId: ObjectID;
    sloIds: Array<ObjectID>;
    from: Date;
    to: Date;
  }): Statement {
    const sloIdStrings: Array<string> = data.sloIds.map(
      (id: ObjectID): string => {
        return id.toString();
      },
    );
    const metricNames: Array<string> = [
      SloHistoryMetricName.BurnRate,
      SloHistoryMetricName.SliPercent,
      SloHistoryMetricName.ErrorBudgetRemainingPercent,
    ];

    const statement: Statement = SQL`SELECT sloId, metricName, argMax(value, tuple(bucketStart, version)) AS latestValue FROM ${AnalyticsTableName.SloHistory} WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: data.projectId,
    }} AND sloId IN (${{
      type: TableColumnType.ObjectID,
      value: new Includes(sloIdStrings),
    }}) AND metricName IN (${{
      type: TableColumnType.Text,
      value: new Includes(metricNames),
    }}) AND bucketStart >= ${{
      type: TableColumnType.Date,
      value: data.from,
    }} AND bucketStart <= ${{
      type: TableColumnType.Date,
      value: data.to,
    }} GROUP BY sloId, metricName`;

    statement.append(
      getQuerySettings({
        maxExecutionTimeInSeconds: CLICKHOUSE_READ_TIMEOUT_SECONDS,
        timeoutOverflowMode: "throw",
        boundScanMemory: true,
      }),
    );

    return statement;
  }

  @CaptureSpan()
  public static async readServiceExceptionCounts(data: {
    projectId: ObjectID;
    serviceIds: Array<ObjectID>;
    from: Date;
    to: Date;
  }): Promise<Map<string, number>> {
    const counts: Map<string, number> = new Map<string, number>();

    if (
      data.serviceIds.length === 0 ||
      data.to.getTime() <= data.from.getTime()
    ) {
      return counts;
    }

    const statement: Statement = this.buildServiceExceptionCountStatement(data);
    const result: Results =
      await ExceptionInstanceService.executeQuery(statement);
    const response: DbJSONResponse = await result.json<{
      data?: Array<JSONObject>;
    }>();
    const rows: Array<JSONObject> = response.data || [];

    for (const row of rows) {
      const entityId: string = String(row["primaryEntityId"] || "").trim();

      if (!entityId) {
        continue;
      }

      counts.set(normalizeId(entityId), Math.max(0, Number(row["cnt"] || 0)));
    }

    return counts;
  }

  @CaptureSpan()
  public static async readServiceTelemetryWindow(data: {
    projectId: ObjectID;
    services: Array<LinkedEntityRef>;
    from: Date;
    to: Date;
  }): Promise<Array<ServiceTelemetrySnapshot>> {
    if (
      data.services.length === 0 ||
      data.to.getTime() <= data.from.getTime()
    ) {
      return [];
    }

    const capped: Array<LinkedEntityRef> = data.services.slice(
      0,
      MAX_TELEMETRY_VERIFICATION_SERVICES,
    );
    const serviceIds: Array<ObjectID> = capped.map(
      (service: LinkedEntityRef): ObjectID => {
        return service.id;
      },
    );
    const durationMinutes: number = Math.max(
      0,
      (data.to.getTime() - data.from.getTime()) / (60 * 1000),
    );
    const bucketSizeInMinutes: number = Math.max(1, Math.ceil(durationMinutes));

    const [traceRows, exceptionCounts]: [
      Array<TraceAnalyticsTableRow>,
      Map<string, number>,
    ] = await Promise.all([
      TraceAggregationService.getAnalyticsTable({
        projectId: data.projectId,
        startTime: data.from,
        endTime: data.to,
        bucketSizeInMinutes,
        chartType: "table",
        metric: "p99Duration",
        groupBy: ["primaryEntityId"],
        serviceIds,
        limit: capped.length,
      }),
      this.readServiceExceptionCounts({
        projectId: data.projectId,
        serviceIds,
        from: data.from,
        to: data.to,
      }),
    ]);

    const traceByServiceId: Map<string, TraceAnalyticsTableRow> = new Map<
      string,
      TraceAnalyticsTableRow
    >();

    for (const row of traceRows) {
      const entityId: string = (
        row.groupValues["primaryEntityId"] || ""
      ).trim();

      if (entityId) {
        traceByServiceId.set(normalizeId(entityId), row);
      }
    }

    const windowStartIso: string = data.from.toISOString();
    const windowEndIso: string = data.to.toISOString();

    return capped.map((service: LinkedEntityRef): ServiceTelemetrySnapshot => {
      const key: string = normalizeId(service.id);
      const trace: TraceAnalyticsTableRow | undefined =
        traceByServiceId.get(key);
      const spanCount: number = Math.max(0, Number(trace?.count || 0));
      const errorSpanCount: number = Math.max(
        0,
        Math.min(spanCount, Number(trace?.errorCount || 0)),
      );
      const errorRate: number = spanCount > 0 ? errorSpanCount / spanCount : 0;
      const p99DurationMs: number = Math.max(
        0,
        Number(trace?.p99DurationMs || 0),
      );
      const exceptionCount: number = exceptionCounts.get(key) || 0;
      const exceptionRatePerMinute: number =
        durationMinutes > 0 ? exceptionCount / durationMinutes : 0;

      return {
        serviceId: service.id.toString(),
        ...(service.name ? { serviceName: service.name } : {}),
        windowStart: windowStartIso,
        windowEnd: windowEndIso,
        spanCount,
        errorSpanCount,
        errorRate,
        p99DurationMs,
        exceptionCount,
        exceptionRatePerMinute,
      };
    });
  }

  @CaptureSpan()
  public static async readSloBaselineHistory(data: {
    projectId: ObjectID;
    sloIds: Array<ObjectID>;
    from: Date;
    to: Date;
  }): Promise<
    Map<
      string,
      {
        burnRate?: number | undefined;
        sliPercentage?: number | undefined;
        errorBudgetRemainingPercentage?: number | undefined;
      }
    >
  > {
    const history: Map<
      string,
      {
        burnRate?: number | undefined;
        sliPercentage?: number | undefined;
        errorBudgetRemainingPercentage?: number | undefined;
      }
    > = new Map();

    if (data.sloIds.length === 0 || data.to.getTime() <= data.from.getTime()) {
      return history;
    }

    const statement: Statement = this.buildSloHistoryBaselineStatement(data);
    const result: Results = await SloHistoryService.executeQuery(statement);
    const response: DbJSONResponse = await result.json<{
      data?: Array<JSONObject>;
    }>();
    const rows: Array<JSONObject> = response.data || [];

    for (const row of rows) {
      const sloId: string = String(row["sloId"] || "").trim();
      const metricName: string = String(row["metricName"] || "").trim();
      const numericValue: number = Number(row["latestValue"]);

      if (!sloId || !Number.isFinite(numericValue)) {
        continue;
      }

      const key: string = normalizeId(sloId);
      const entry: {
        burnRate?: number | undefined;
        sliPercentage?: number | undefined;
        errorBudgetRemainingPercentage?: number | undefined;
      } = history.get(key) || {};

      if (metricName === SloHistoryMetricName.BurnRate && numericValue >= 0) {
        entry.burnRate = numericValue;
      } else if (metricName === SloHistoryMetricName.SliPercent) {
        entry.sliPercentage = numericValue;
      } else if (
        metricName === SloHistoryMetricName.ErrorBudgetRemainingPercent
      ) {
        entry.errorBudgetRemainingPercentage = numericValue;
      }

      history.set(key, entry);
    }

    return history;
  }

  @CaptureSpan()
  public static async readSloSnapshots(data: {
    projectId: ObjectID;
    slos: Array<LinkedEntityRef>;
    executedAt?: Date | undefined;
    now: Date;
  }): Promise<Array<SloVerificationSnapshot>> {
    if (data.slos.length === 0) {
      return [];
    }

    const capped: Array<LinkedEntityRef> = data.slos.slice(
      0,
      MAX_TELEMETRY_VERIFICATION_SLOS,
    );
    const sloIds: Array<ObjectID> = capped.map(
      (slo: LinkedEntityRef): ObjectID => {
        return slo.id;
      },
    );

    const rows: Array<ServiceLevelObjective> =
      await ServiceLevelObjectiveService.findBy({
        query: {
          projectId: data.projectId,
          _id: QueryHelper.any(sloIds),
        },
        select: {
          _id: true,
          name: true,
          isEnabled: true,
          isArchived: true,
          sloStatus: true,
          currentBurnRate: true,
          currentSliPercentage: true,
          errorBudgetRemainingPercentage: true,
          targetPercentage: true,
          lastEvaluatedAt: true,
        },
        limit: MAX_TELEMETRY_VERIFICATION_SLOS,
        skip: 0,
        props: { isRoot: true },
      });

    const activeSlos: Array<ServiceLevelObjective> = rows.filter(
      (slo: ServiceLevelObjective): boolean => {
        return (
          Boolean(slo.id) && slo.isEnabled !== false && slo.isArchived !== true
        );
      },
    );

    if (activeSlos.length === 0) {
      return [];
    }

    const activeSloIds: Array<ObjectID> = activeSlos.map(
      (slo: ServiceLevelObjective): ObjectID => {
        return slo.id!;
      },
    );

    const rules: Array<ServiceLevelObjectiveBurnRateRule> =
      await ServiceLevelObjectiveBurnRateRuleService.findBy({
        query: {
          projectId: data.projectId,
          serviceLevelObjectiveId: QueryHelper.any(activeSloIds),
          isEnabled: true,
        },
        select: {
          _id: true,
          serviceLevelObjectiveId: true,
          burnRateThreshold: true,
          longWindowInMinutes: true,
          lastAlertCreatedAt: true,
          lastAlertResolvedAt: true,
          lastIncidentCreatedAt: true,
          lastIncidentResolvedAt: true,
        },
        limit: MAX_BURN_RATE_RULES_READ,
        skip: 0,
        props: { isRoot: true },
      });

    const rulesBySloId: Map<
      string,
      Array<ServiceLevelObjectiveBurnRateRule>
    > = new Map();

    for (const rule of rules) {
      if (!rule.serviceLevelObjectiveId) {
        continue;
      }

      const key: string = normalizeId(rule.serviceLevelObjectiveId);
      const list: Array<ServiceLevelObjectiveBurnRateRule> =
        rulesBySloId.get(key) || [];

      list.push(rule);
      rulesBySloId.set(key, list);
    }

    const capturedAtIso: string = data.now.toISOString();
    const executedAtMs: number | undefined = data.executedAt?.getTime();

    return activeSlos.map(
      (slo: ServiceLevelObjective): SloVerificationSnapshot => {
        const key: string = normalizeId(slo.id!);
        const sloRules: Array<ServiceLevelObjectiveBurnRateRule> =
          rulesBySloId.get(key) || [];

        let lowestThreshold: number | undefined = undefined;
        let hasFiringRule: boolean = false;
        let ruleResolvedAfterRemediation: boolean = false;
        const canFire: boolean = canSloFireBurnRateRules({
          isEnabled: slo.isEnabled,
          sloStatus: slo.sloStatus,
        });

        for (const rule of sloRules) {
          if (
            typeof rule.burnRateThreshold === "number" &&
            Number.isFinite(rule.burnRateThreshold) &&
            rule.burnRateThreshold > 0 &&
            isComparedWithCurrentBurnRate(rule.longWindowInMinutes)
          ) {
            if (
              lowestThreshold === undefined ||
              rule.burnRateThreshold < lowestThreshold
            ) {
              lowestThreshold = rule.burnRateThreshold;
            }
          }

          if (canFire && isBurnRateRuleFiring(rule)) {
            hasFiringRule = true;
          }

          if (executedAtMs !== undefined) {
            const alertCreatedMs: number | undefined =
              rule.lastAlertCreatedAt?.getTime();
            const alertResolvedMs: number | undefined =
              rule.lastAlertResolvedAt?.getTime();
            const incidentCreatedMs: number | undefined =
              rule.lastIncidentCreatedAt?.getTime();
            const incidentResolvedMs: number | undefined =
              rule.lastIncidentResolvedAt?.getTime();

            if (
              (alertCreatedMs !== undefined &&
                alertResolvedMs !== undefined &&
                alertCreatedMs <= executedAtMs &&
                alertResolvedMs > executedAtMs) ||
              (incidentCreatedMs !== undefined &&
                incidentResolvedMs !== undefined &&
                incidentCreatedMs <= executedAtMs &&
                incidentResolvedMs > executedAtMs)
            ) {
              ruleResolvedAfterRemediation = true;
            }
          }
        }

        const lastEvaluatedDate: Date | null = parseValidDate(
          slo.lastEvaluatedAt,
        );

        return {
          sloId: slo.id!.toString(),
          ...(slo.name ? { sloName: slo.name } : {}),
          capturedAt: capturedAtIso,
          ...(slo.sloStatus !== undefined ? { sloStatus: slo.sloStatus } : {}),
          ...(typeof slo.currentBurnRate === "number" &&
          Number.isFinite(slo.currentBurnRate)
            ? { currentBurnRate: slo.currentBurnRate }
            : {}),
          ...(typeof slo.currentSliPercentage === "number" &&
          Number.isFinite(slo.currentSliPercentage)
            ? { currentSliPercentage: slo.currentSliPercentage }
            : {}),
          ...(typeof slo.errorBudgetRemainingPercentage === "number" &&
          Number.isFinite(slo.errorBudgetRemainingPercentage)
            ? {
                errorBudgetRemainingPercentage:
                  slo.errorBudgetRemainingPercentage,
              }
            : {}),
          ...(typeof slo.targetPercentage === "number" &&
          Number.isFinite(slo.targetPercentage)
            ? { targetPercentage: slo.targetPercentage }
            : {}),
          ...(lowestThreshold !== undefined
            ? { burnRateThreshold: lowestThreshold }
            : {}),
          hasFiringBurnRateRule: hasFiringRule,
          ...(ruleResolvedAfterRemediation
            ? { ruleResolvedAfterRemediation: true }
            : {}),
          ...(lastEvaluatedDate
            ? { lastEvaluatedAt: lastEvaluatedDate.toISOString() }
            : {}),
        };
      },
    );
  }

  /*
   * Captures a pre-remediation baseline snapshot for a suggestion's linked
   * services and SLOs. Can be called when scheduling verification (pre-fix)
   * or on demand on the first verification sweep using the pre-execution
   * window `[executedAt - preWindowMinutes, executedAt]`.
   */
  @CaptureSpan()
  public static async captureBaselineForSuggestion(data: {
    suggestion: AutoRemediationSuggestion;
    executedAt?: Date | undefined;
    now?: Date | undefined;
    preWindowMinutes?: number | undefined;
    linkedSignals?: SubjectLinkedSignals | undefined;
    currentSloSnapshots?: Array<SloVerificationSnapshot> | undefined;
  }): Promise<TelemetryVerificationBaseline | null> {
    if (!data.suggestion.projectId) {
      return null;
    }

    const now: Date = data.now || OneUptimeDate.getCurrentDate();
    const executedAt: Date = data.executedAt || now;
    const preWindowMinutes: number =
      data.preWindowMinutes && data.preWindowMinutes > 0
        ? data.preWindowMinutes
        : DEFAULT_TELEMETRY_VERIFICATION_THRESHOLDS.preWindowMinutes;

    const linked: SubjectLinkedSignals =
      data.linkedSignals ||
      (await this.readSubjectLinkedSignals(data.suggestion));

    if (linked.services.length === 0 && linked.slos.length === 0) {
      return null;
    }

    const preWindowStart: Date = OneUptimeDate.addRemoveMinutes(
      executedAt,
      -preWindowMinutes,
    );

    const services: Array<ServiceTelemetrySnapshot> =
      linked.services.length > 0
        ? await this.readServiceTelemetryWindow({
            projectId: data.suggestion.projectId,
            services: linked.services,
            from: preWindowStart,
            to: executedAt,
          })
        : [];

    let slos: Array<SloVerificationSnapshot> = [];

    if (linked.slos.length > 0) {
      const liveSlos: Array<SloVerificationSnapshot> =
        data.currentSloSnapshots ||
        (await this.readSloSnapshots({
          projectId: data.suggestion.projectId,
          slos: linked.slos,
          executedAt,
          now,
        }));

      const sloHistoryFrom: Date = OneUptimeDate.addRemoveMinutes(
        executedAt,
        -DEFAULT_TELEMETRY_VERIFICATION_THRESHOLDS.sloHistoryLookbackMinutes,
      );

      let historyBySloId: Map<
        string,
        {
          burnRate?: number | undefined;
          sliPercentage?: number | undefined;
          errorBudgetRemainingPercentage?: number | undefined;
        }
      > = new Map();

      try {
        historyBySloId = await this.readSloBaselineHistory({
          projectId: data.suggestion.projectId,
          sloIds: liveSlos.map((slo: SloVerificationSnapshot): ObjectID => {
            return new ObjectID(slo.sloId);
          }),
          from: sloHistoryFrom,
          to: executedAt,
        });
      } catch (error) {
        logger.warn(
          `TelemetryRemediationVerifier: could not read SloHistory baseline for suggestion ${data.suggestion.id?.toString()}: ${error}`,
        );
      }

      const executedAtMs: number = executedAt.getTime();

      slos = liveSlos.map(
        (live: SloVerificationSnapshot): SloVerificationSnapshot => {
          const hist:
            | {
                burnRate?: number | undefined;
                sliPercentage?: number | undefined;
                errorBudgetRemainingPercentage?: number | undefined;
              }
            | undefined = historyBySloId.get(normalizeId(live.sloId));

          const evaluatedDate: Date | null = parseValidDate(
            live.lastEvaluatedAt,
          );
          const liveIsPreRemediation: boolean =
            evaluatedDate !== null && evaluatedDate.getTime() <= executedAtMs;

          if (liveIsPreRemediation) {
            return {
              ...live,
              capturedAt: executedAt.toISOString(),
              ...(hist?.burnRate !== undefined &&
              live.currentBurnRate === undefined
                ? { currentBurnRate: hist.burnRate }
                : {}),
              ...(hist?.sliPercentage !== undefined &&
              live.currentSliPercentage === undefined
                ? { currentSliPercentage: hist.sliPercentage }
                : {}),
              ...(hist?.errorBudgetRemainingPercentage !== undefined &&
              live.errorBudgetRemainingPercentage === undefined
                ? {
                    errorBudgetRemainingPercentage:
                      hist.errorBudgetRemainingPercentage,
                  }
                : {}),
            };
          }

          if (hist && hist.burnRate !== undefined) {
            return {
              sloId: live.sloId,
              ...(live.sloName ? { sloName: live.sloName } : {}),
              capturedAt: executedAt.toISOString(),
              currentBurnRate: hist.burnRate,
              ...(hist.sliPercentage !== undefined
                ? { currentSliPercentage: hist.sliPercentage }
                : {}),
              ...(hist.errorBudgetRemainingPercentage !== undefined
                ? {
                    errorBudgetRemainingPercentage:
                      hist.errorBudgetRemainingPercentage,
                  }
                : {}),
              ...(live.targetPercentage !== undefined
                ? { targetPercentage: live.targetPercentage }
                : {}),
              ...(live.burnRateThreshold !== undefined
                ? { burnRateThreshold: live.burnRateThreshold }
                : {}),
            };
          }

          /*
           * Live SLO has already been re-evaluated after executedAt and no
           * SloHistory point was found before executedAt. Keep the SLO ref
           * and threshold without copying post-remediation burn rates into
           * the baseline so the evaluator fails closed unless the SLO is
           * still degraded or a burn-rate rule resolved after remediation.
           */
          return {
            sloId: live.sloId,
            ...(live.sloName ? { sloName: live.sloName } : {}),
            capturedAt: executedAt.toISOString(),
            ...(live.targetPercentage !== undefined
              ? { targetPercentage: live.targetPercentage }
              : {}),
            ...(live.burnRateThreshold !== undefined
              ? { burnRateThreshold: live.burnRateThreshold }
              : {}),
          };
        },
      );
    }

    const baseline: TelemetryVerificationBaseline = {
      capturedAt: now.toISOString(),
      executedAt: executedAt.toISOString(),
      preWindowMinutes,
      ...(services.length > 0 ? { services } : {}),
      ...(slos.length > 0 ? { slos } : {}),
    };

    return TelemetryVerificationBaselineUtil.hasSignals(baseline)
      ? baseline
      : null;
  }

  /*
   * Best-effort persistence of a newly captured baseline onto an existing
   * JSONB column of AutoRemediationSuggestion (`commandPlan` or
   * `mcpToolCallPlan`) so subsequent verification sweeps reuse one immutable
   * baseline without re-querying historical windows.
   */
  @CaptureSpan()
  public static async persistBaselineOnSuggestion(data: {
    suggestion: AutoRemediationSuggestion;
    baseline: TelemetryVerificationBaseline;
  }): Promise<void> {
    if (!data.suggestion.id) {
      return;
    }

    if (
      data.suggestion.suggestionType ===
      AutoRemediationSuggestionType.CommandPlan
    ) {
      await CommandPlanExecutor.recordTelemetryVerificationBaseline({
        suggestionId: data.suggestion.id,
        baseline: data.baseline,
      });
      return;
    }

    if (
      data.suggestion.suggestionType ===
      AutoRemediationSuggestionType.McpToolCalls
    ) {
      try {
        const current: AutoRemediationSuggestion | null =
          await AutoRemediationSuggestionService.findOneById({
            id: data.suggestion.id,
            select: { _id: true, mcpToolCallPlan: true },
            props: { isRoot: true },
          });

        const parsed: ExternalMcpToolCallPlan | null =
          ExternalMcpToolCallPlanUtil.parse(current?.mcpToolCallPlan);

        if (!parsed || parsed.telemetryVerificationBaseline) {
          return;
        }

        parsed.telemetryVerificationBaseline = data.baseline;

        await AutoRemediationSuggestionService.updateOneById({
          id: data.suggestion.id,
          data: {
            mcpToolCallPlan: ExternalMcpToolCallPlanUtil.toJSON(parsed),
          } as never,
          props: { isRoot: true },
        });
      } catch (error) {
        logger.error(
          `TelemetryRemediationVerifier: could not persist baseline on MCP suggestion ${data.suggestion.id.toString()}: ${error}`,
        );
      }
    }
  }

  /*
   * End-to-end telemetry / SLO verification for a monitor-less suggestion.
   * Returns null when the subject has no linked services or SLOs (so the
   * caller falls back to Skipped quietly).
   */
  @CaptureSpan()
  public static async evaluateForSuggestion(data: {
    suggestion: AutoRemediationSuggestion;
    commandPlan?: AiRemediationCommandPlan | null | undefined;
    mcpToolCallPlan?: ExternalMcpToolCallPlan | null | undefined;
    runbookExecution?: RunbookExecution | null | undefined;
    now?: Date | undefined;
  }): Promise<TelemetryVerificationEvaluation | null> {
    if (!data.suggestion.projectId) {
      return null;
    }

    const now: Date = data.now || OneUptimeDate.getCurrentDate();
    const storedBaseline: TelemetryVerificationBaseline | undefined =
      data.commandPlan?.telemetryVerificationBaseline ||
      data.mcpToolCallPlan?.telemetryVerificationBaseline;

    const anchors: RemediationTimeAnchors = resolveRemediationTimeAnchors({
      suggestion: data.suggestion,
      commandPlan: data.commandPlan,
      mcpToolCallPlan: data.mcpToolCallPlan,
      runbookExecution: data.runbookExecution,
      storedBaseline,
      now,
    });

    try {
      let baseline: TelemetryVerificationBaseline | null =
        storedBaseline &&
        TelemetryVerificationBaselineUtil.hasSignals(storedBaseline)
          ? storedBaseline
          : null;
      let capturedFreshBaseline: TelemetryVerificationBaseline | undefined =
        undefined;
      let preReadCurrentSlos: Array<SloVerificationSnapshot> | undefined =
        undefined;

      if (!baseline) {
        const linked: SubjectLinkedSignals =
          await this.readSubjectLinkedSignals(data.suggestion);

        if (linked.services.length === 0 && linked.slos.length === 0) {
          return null;
        }

        if (linked.slos.length > 0) {
          preReadCurrentSlos = await this.readSloSnapshots({
            projectId: data.suggestion.projectId,
            slos: linked.slos,
            executedAt: anchors.executedAt,
            now,
          });
        }

        baseline = await this.captureBaselineForSuggestion({
          suggestion: data.suggestion,
          executedAt: anchors.executedAt,
          now,
          linkedSignals: linked,
          currentSloSnapshots: preReadCurrentSlos,
        });

        if (!baseline) {
          return null;
        }

        capturedFreshBaseline = baseline;
      }

      let serviceEvaluation: TelemetryVerificationEvaluation | null = null;
      let sloEvaluation: TelemetryVerificationEvaluation | null = null;

      if (baseline.services && baseline.services.length > 0) {
        const serviceRefs: Array<LinkedEntityRef> = baseline.services.map(
          (service: ServiceTelemetrySnapshot): LinkedEntityRef => {
            return {
              id: new ObjectID(service.serviceId),
              ...(service.serviceName ? { name: service.serviceName } : {}),
            };
          },
        );

        const currentServices: Array<ServiceTelemetrySnapshot> =
          now.getTime() > anchors.postWindowStart.getTime()
            ? await this.readServiceTelemetryWindow({
                projectId: data.suggestion.projectId,
                services: serviceRefs,
                from: anchors.postWindowStart,
                to: now,
              })
            : [];

        serviceEvaluation = evaluateServiceTelemetryRecovery({
          baseline: baseline.services,
          current: currentServices,
        });
      }

      if (baseline.slos && baseline.slos.length > 0) {
        const sloRefs: Array<LinkedEntityRef> = baseline.slos.map(
          (slo: SloVerificationSnapshot): LinkedEntityRef => {
            return {
              id: new ObjectID(slo.sloId),
              ...(slo.sloName ? { name: slo.sloName } : {}),
            };
          },
        );

        const currentSlos: Array<SloVerificationSnapshot> =
          preReadCurrentSlos ||
          (await this.readSloSnapshots({
            projectId: data.suggestion.projectId,
            slos: sloRefs,
            executedAt: anchors.executedAt,
            now,
          }));

        sloEvaluation = evaluateSloRecovery({
          baseline: baseline.slos,
          current: currentSlos,
          postWindowStart: anchors.postWindowStart,
        });
      }

      const combined: TelemetryVerificationEvaluation | null =
        combineVerificationEvaluations(sloEvaluation, serviceEvaluation);

      if (!combined) {
        return null;
      }

      return {
        ...combined,
        ...(capturedFreshBaseline
          ? { capturedBaseline: capturedFreshBaseline }
          : {}),
      };
    } catch (error) {
      logger.error(
        `TelemetryRemediationVerifier: failed to read telemetry/SLO signals for suggestion ${data.suggestion.id?.toString()}: ${error}`,
      );

      // Fail closed: transient telemetry/SLO read errors never falsely verify.
      return {
        status: TelemetryVerificationVerdictStatus.InsufficientSignal,
        canWait: true,
        summary:
          "Could not read telemetry or SLO signals to verify recovery yet.",
      };
    }
  }
}
