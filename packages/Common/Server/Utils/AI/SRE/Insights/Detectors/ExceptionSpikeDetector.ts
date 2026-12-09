import ObjectID from "../../../../../../Types/ObjectID";
import OneUptimeDate from "../../../../../../Types/Date";
import SortOrder from "../../../../../../Types/BaseDatabase/SortOrder";
import { JSONObject } from "../../../../../../Types/JSON";
import IncludesNone from "../../../../../../Types/BaseDatabase/IncludesNone";
import { NON_ACTIONABLE_ERROR_CLASSES } from "../../../../../../Types/Telemetry/ErrorClass";
import { getOccurrenceFingerprintQuery } from "../../../../../../Types/Telemetry/ExceptionGroupFingerprints";
import AIInsightType from "../../../../../../Types/AI/AIInsightType";
import AIInsightSeverity from "../../../../../../Types/AI/AIInsightSeverity";
import TelemetryException from "../../../../../../Models/DatabaseModels/TelemetryException";
import Service from "../../../../../../Models/DatabaseModels/Service";
import TelemetryExceptionService, {
  ExceptionOfGroup,
} from "../../../../../Services/TelemetryExceptionService";
import ExceptionInstanceService from "../../../../../Services/ExceptionInstanceService";
import ServiceService from "../../../../../Services/ServiceService";
import QueryHelper from "../../../../../Types/Database/QueryHelper";
import { sanitizeExceptionMessage } from "../../../../Telemetry/ExceptionSanitizer";
import {
  EXCEPTION_LABEL_MESSAGE_MAX_LENGTH,
  buildExceptionLabel,
} from "./ExceptionIdentity";
import ExceptionOwnCode, { ExceptionOwnCodeReading } from "./ExceptionOwnCode";
import { buildExceptionSpikeDetail } from "../../../../../../Utils/Exceptions/ExceptionInsight";
import {
  InsightCandidate,
  InsightDetector,
  InsightScanContext,
} from "../Types";

/*
 * ExceptionSpike — an ESTABLISHED exception (first seen more than a day
 * ago) whose recent hourly occurrence rate blew past its own 24-hour
 * baseline, including the dormant-awakening case (an old exception that was
 * quiet all day suddenly firing). Candidates come cheap from Postgres
 * (group table); the actual rates come from ClickHouse counts in the two
 * windows (fingerprint bloom index + time range — the exception-monitor
 * count idiom), over each candidate's own occurrences and those of the
 * exceptions merged into it, which count on it - every candidate's in one
 * statement, counted by fingerprint and summed per candidate.
 * Deterministic — no LLM anywhere in this detector.
 *
 * A finding also says where in the application's own code the exception
 * was raised (ExceptionOwnCode), read for the spiking ones only: the
 * Exceptions product's AI section opens a pull request on its own only for
 * an exception raised in your own code (Utils/Exceptions/ExceptionInsight).
 */

// The spike window: occurrences in the last hour, compared to...
export const EXCEPTION_SPIKE_RECENT_WINDOW_HOURS: number = 1;

/*
 * ...the exception's own average hourly rate over the 24 hours BEFORE the
 * spike window. Self-baselining means a chronically noisy exception does
 * not alert on its normal noise.
 */
export const EXCEPTION_SPIKE_BASELINE_WINDOW_HOURS: number = 24;

/*
 * Absolute floor: below 10 occurrences/hour a "5x spike" can be 2→10 raw
 * events — statistically meaningless and guaranteed inbox noise.
 */
export const EXCEPTION_SPIKE_MIN_RECENT_COUNT: number = 10;

/*
 * Rate multiplier that counts as a spike. The baseline hourly average is
 * floored at 1 (see evaluateSpike) so near-zero baselines don't produce
 * infinite multipliers; the dormant case (prior24 == 0, recent >= 10) then
 * falls out of the same rule automatically.
 */
export const EXCEPTION_SPIKE_MIN_MULTIPLIER: number = 5;

// A >= 10x spike is a step change, not a fluctuation — escalate to High.
export const EXCEPTION_SPIKE_HIGH_SEVERITY_MULTIPLIER: number = 10;

/*
 * Candidate cap per scan tick: the candidates' occurrences are counted in
 * one bounded statement, by their fingerprints (it was two counts a
 * candidate, 50 statements for 25), so the cap bounds that statement's IN
 * list. Sorted by lifetime occurrence count so the perennial heavy hitters
 * are always inspected first.
 */
export const EXCEPTION_SPIKE_CANDIDATE_LIMIT: number = 25;

// Titles must stay scannable in a list — truncate long exception messages.
export const EXCEPTION_SPIKE_TITLE_MESSAGE_MAX_LENGTH: number =
  EXCEPTION_LABEL_MESSAGE_MAX_LENGTH;

export interface ExceptionSpikeDecision {
  isSpike: boolean;
  // recent count / max(baseline hourly average, 1).
  multiplier: number;
  severity: AIInsightSeverity;
  // prior-window count / EXCEPTION_SPIKE_BASELINE_WINDOW_HOURS (unfloored).
  baselineHourlyAverage: number;
  // Zero occurrences in the whole baseline window, then a burst.
  isDormantAwakening: boolean;
}

export default class ExceptionSpikeDetector implements InsightDetector {
  public insightType: AIInsightType = AIInsightType.ExceptionSpike;

  /*
   * Pure decision: recent-hour count vs the prior 24h window count.
   * Spike ⇔ recent >= EXCEPTION_SPIKE_MIN_RECENT_COUNT AND
   * recent >= EXCEPTION_SPIKE_MIN_MULTIPLIER * max(prior/24, 1).
   */
  public static evaluateSpike(
    recentCount: number,
    priorWindowCount: number,
    sensitivityMultiplier: number = 1,
  ): ExceptionSpikeDecision {
    const effectiveSensitivity: number =
      Number.isFinite(sensitivityMultiplier) && sensitivityMultiplier > 1
        ? sensitivityMultiplier
        : 1;
    const baselineHourlyAverage: number =
      priorWindowCount / EXCEPTION_SPIKE_BASELINE_WINDOW_HOURS;
    const effectiveBaseline: number = Math.max(baselineHourlyAverage, 1);
    const multiplier: number = recentCount / effectiveBaseline;

    const isSpike: boolean =
      recentCount >= EXCEPTION_SPIKE_MIN_RECENT_COUNT &&
      multiplier >= EXCEPTION_SPIKE_MIN_MULTIPLIER * effectiveSensitivity;

    return {
      isSpike,
      multiplier,
      severity:
        multiplier >= EXCEPTION_SPIKE_HIGH_SEVERITY_MULTIPLIER
          ? AIInsightSeverity.High
          : AIInsightSeverity.Medium,
      baselineHourlyAverage,
      isDormantAwakening:
        priorWindowCount === 0 &&
        recentCount >= EXCEPTION_SPIKE_MIN_RECENT_COUNT,
    };
  }

  /*
   * Human label for the exception: the type AND the message, because either
   * one alone collides across findings (see ExceptionIdentity).
   */
  public static buildExceptionLabel(
    exceptionType: string | undefined,
    message: string | undefined,
  ): string {
    return buildExceptionLabel(
      exceptionType,
      message,
      EXCEPTION_SPIKE_TITLE_MESSAGE_MAX_LENGTH,
    );
  }

  /*
   * Stable dedupe key, keyed on the exception GROUP id (ingest dedupe unit).
   *
   * DELIBERATELY NOT the failure-mode key NewExceptionDetector files under.
   * That detector's evidence is a Postgres column it can simply add up across
   * the groups of one failure mode; a spike is a RATE, measured per exception
   * in ClickHouse - over its own fingerprint and those a person merged into
   * it as the same bug, never over siblings nobody merged. Rolling several
   * exceptions into one insight would mean summing their windows and
   * re-deciding the spike on the total — which changes what counts as a
   * spike, not just how many rows it files. The title carries the type, the
   * message and the multiplier, so sibling groups read as distinct rows
   * rather than as copies.
   */
  public static buildFingerprint(telemetryExceptionId: string): string {
    return `exception-spike:${telemetryExceptionId}`;
  }

  public async detect(
    context: InsightScanContext,
  ): Promise<Array<InsightCandidate>> {
    const recentWindowStart: Date = OneUptimeDate.addRemoveHours(
      context.now,
      -1 * EXCEPTION_SPIKE_RECENT_WINDOW_HOURS,
    );
    const priorWindowStart: Date = OneUptimeDate.addRemoveHours(
      recentWindowStart,
      -1 * EXCEPTION_SPIKE_BASELINE_WINDOW_HOURS,
    );
    const establishedBefore: Date = OneUptimeDate.addRemoveHours(
      context.now,
      -1 * EXCEPTION_SPIKE_BASELINE_WINDOW_HOURS,
    );

    /*
     * Candidates: established exception groups (born before the baseline
     * window so they HAVE a baseline) that were active in the spike
     * window. Anything younger is NewExceptionDetector's territory.
     */
    const candidateQuery: JSONObject = {
      projectId: context.projectId,
      lastSeenAt: QueryHelper.greaterThanEqualTo(recentWindowStart),
      firstSeenAt: QueryHelper.lessThan(establishedBefore),
      isResolved: false,
      isArchived: false,
      /*
       * Muted fault domains never file an insight. A spike in rejected
       * logins or malformed input is a traffic story, not a code defect —
       * and each candidate's occurrences are counted before it can even be
       * dropped, so excluding them here saves the scan as well as the LLM
       * budget. Mirrors the Issues list scope.
       */
      errorClass: new IncludesNone([...NON_ACTIONABLE_ERROR_CLASSES]),
    };

    const exceptions: Array<TelemetryException> =
      await TelemetryExceptionService.findBy({
        query: candidateQuery as never,
        select: {
          _id: true,
          message: true,
          exceptionType: true,
          fingerprint: true,
          occuranceCount: true,
          firstSeenAt: true,
          primaryEntityId: true,
        },
        sort: {
          occuranceCount: SortOrder.Descending,
        },
        limit: EXCEPTION_SPIKE_CANDIDATE_LIMIT,
        skip: 0,
        props: { isRoot: true },
      });

    // The spiking exceptions, with what the detail and evidence say.
    const spikes: Array<{
      exception: TelemetryException;
      recentCount: number;
      priorCount: number;
      decision: ExceptionSpikeDecision;
    }> = [];

    /*
     * An exception's occurrences are its own and those of the exceptions
     * merged into it, which count on it: one read of what was merged into
     * the candidates (TelemetryExceptionService.getGroupFingerprints). A
     * candidate nothing was merged into is counted by its own fingerprint.
     */
    const groupFingerprints: Map<
      string,
      Array<string>
    > = await TelemetryExceptionService.getGroupFingerprints({
      projectId: context.projectId,
      exceptions: exceptions
        .filter((exception: TelemetryException): boolean => {
          return Boolean(exception.id && exception.fingerprint);
        })
        .map((exception: TelemetryException): ExceptionOfGroup => {
          return { id: exception.id!, fingerprint: exception.fingerprint! };
        }),
    });

    // Each candidate's group fingerprints: what its occurrences carry.
    const counted: Array<{
      exception: TelemetryException;
      fingerprints: Array<string>;
    }> = [];

    for (const exception of exceptions) {
      if (!exception.id || !exception.fingerprint) {
        continue;
      }

      counted.push({
        exception,
        fingerprints: Array.from(
          new Set<string>(
            groupFingerprints.get(exception.id.toString().toLowerCase()) || [
              exception.fingerprint,
            ],
          ),
        ),
      });
    }

    /*
     * Every candidate's occurrences in the spike window and in the baseline
     * window, counted by fingerprint in ONE bounded ClickHouse statement
     * (fingerprint bloom + time range - the
     * MonitorTelemetryMonitor.monitorException idiom): what two counts a
     * candidate - its group's fingerprints in each window, both ends in -
     * counted, summed per candidate below. Occurrence `time` is
     * client-reported, so both windows use the same clock and skew cancels
     * out within the comparison.
     */
    const countsByFingerprint: Map<string, Array<number>> = counted.length > 0
      ? await ExceptionInstanceService.countPerValueInWindows({
          query: {
            projectId: context.projectId,
            fingerprint: getOccurrenceFingerprintQuery(
              Array.from(
                new Set<string>(
                  counted.flatMap(
                    (candidate: { fingerprints: Array<string> }) => {
                      return candidate.fingerprints;
                    },
                  ),
                ),
              ),
            ),
          } as never,
          valueColumnName: "fingerprint",
          timeColumnName: "time",
          windows: [
            { startsAt: recentWindowStart, endsAt: context.now },
            { startsAt: priorWindowStart, endsAt: recentWindowStart },
          ],
          props: { isRoot: true },
        })
      : new Map<string, Array<number>>();

    for (const candidate of counted) {
      let recentCount: number = 0;
      let priorCount: number = 0;

      for (const fingerprint of candidate.fingerprints) {
        const counts: Array<number> = countsByFingerprint.get(fingerprint) || [
          0, 0,
        ];

        recentCount += counts[0] || 0;
        priorCount += counts[1] || 0;
      }

      const decision: ExceptionSpikeDecision =
        ExceptionSpikeDetector.evaluateSpike(
          recentCount,
          priorCount,
          context.sensitivityMultiplier,
        );

      if (!decision.isSpike) {
        continue;
      }

      spikes.push({
        exception: candidate.exception,
        recentCount,
        priorCount,
        decision,
      });
    }

    // Where each one's code is: one read of their stack traces.
    const ownCode: Map<string, ExceptionOwnCodeReading> =
      spikes.length > 0
        ? await ExceptionOwnCode.readMany({
            projectId: context.projectId,
            telemetryExceptionIds: spikes.map(
              (spike: { exception: TelemetryException }): ObjectID => {
                return spike.exception.id!;
              },
            ),
          })
        : new Map<string, ExceptionOwnCodeReading>();

    const candidates: Array<InsightCandidate> = [];

    for (const spike of spikes) {
      const exception: TelemetryException = spike.exception;
      const decision: ExceptionSpikeDecision = spike.decision;

      if (!exception.id) {
        continue;
      }

      const serviceName: string | null = await this.resolveServiceName(
        exception.primaryEntityId,
      );

      /*
       * The message flows into the insight title/detail/evidence, and from
       * there into the triage LLM prompt — sanitize it once here so no
       * interpolated user data (IDs, emails, domains) rides along. The raw
       * message stays on the exception row for the dashboard.
       */
      const safeMessage: string = sanitizeExceptionMessage(
        exception.message || "",
      );

      const label: string = ExceptionSpikeDetector.buildExceptionLabel(
        exception.exceptionType,
        safeMessage,
      );

      const firstSeenAtIso: string | undefined = exception.firstSeenAt
        ? exception.firstSeenAt.toISOString()
        : undefined;

      const code: ExceptionOwnCodeReading | undefined = ownCode.get(
        exception.id.toString(),
      );

      candidates.push({
        insightType: AIInsightType.ExceptionSpike,
        fingerprint: ExceptionSpikeDetector.buildFingerprint(
          exception.id.toString(),
        ),
        title: `Exception spike: ${label} at ${decision.multiplier.toFixed(1)}x normal rate${serviceName ? ` in ${serviceName}` : ""}`,
        detailMarkdown: buildExceptionSpikeDetail({
          label,
          message: safeMessage,
          serviceName,
          isDormantAwakening: decision.isDormantAwakening,
          recentWindowHours: EXCEPTION_SPIKE_RECENT_WINDOW_HOURS,
          recentOccurrenceCount: spike.recentCount,
          baselineWindowHours: EXCEPTION_SPIKE_BASELINE_WINDOW_HOURS,
          baselineHourlyAverage: decision.baselineHourlyAverage,
          priorWindowCount: spike.priorCount,
          multiplier: decision.multiplier,
          firstSeenAt: firstSeenAtIso,
          totalOccurrenceCount: exception.occuranceCount || 0,
          stackFrameCount: code?.stackFrameCount,
          ownCodeFrames: code?.ownCodeFrames,
        }),
        severity: decision.severity,
        serviceName: serviceName || undefined,
        telemetryServiceId: serviceName ? exception.primaryEntityId : undefined,
        telemetryExceptionId: exception.id,
        evidence: {
          exception: {
            exceptionMessage: safeMessage,
            exceptionType: exception.exceptionType,
            recentOccurrenceCount: spike.recentCount,
            baselineHourlyAverage: decision.baselineHourlyAverage,
            spikeMultiplier: decision.multiplier,
            totalOccurrenceCount: exception.occuranceCount,
            firstSeenAt: firstSeenAtIso,
            ...(serviceName && exception.primaryEntityId
              ? { serviceId: exception.primaryEntityId.toString() }
              : {}),
            ...(code
              ? {
                  stackFrameCount: code.stackFrameCount,
                  ownCodeFrames: code.ownCodeFrames,
                }
              : {}),
          },
        },
      });
    }

    return candidates;
  }

  /*
   * Best-effort service attribution: primaryEntityId is polymorphic and
   * findOneById returns null for non-Service kinds — the insight then
   * ships without a service name.
   */
  private async resolveServiceName(
    primaryEntityId: ObjectID | undefined,
  ): Promise<string | null> {
    if (!primaryEntityId) {
      return null;
    }
    const service: Service | null = await ServiceService.findOneById({
      id: primaryEntityId,
      select: { name: true },
      props: { isRoot: true },
    });
    return service?.name || null;
  }
}
