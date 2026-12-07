import ObjectID from "../../../../../Types/ObjectID";
import AIInsightType from "../../../../../Types/AI/AIInsightType";
import AIInsightSeverity from "../../../../../Types/AI/AIInsightSeverity";
import AIInsightEvidence from "../../../../../Types/AI/AIInsightEvidence";

/*
 * AI Insights — detector contracts.
 *
 * THE RULE: no LLM in the watch loop. Detectors are deterministic
 * statistical sensors — they compare counts, percentiles and means against
 * the project's own baselines and emit candidates with the evidence already
 * computed. The LLM only engages per-finding AFTERWARDS (budgeted, read-only
 * triage), and the decision to open a fix task is deterministic too
 * (readiness/evidence-based, never LLM-decided).
 */

// What the scanner hands every detector for one project's scan tick.
export interface InsightScanContext {
  projectId: ObjectID;
  // The scan tick's single clock — all windows are computed from this.
  now: Date;
  /*
   * When the run of the scan this project's scan belongs to began: a long run
   * reaches its last projects minutes later. Which looks run on a scan is the
   * scanner's to decide (InsightDetector.look); without Valkey it decides by
   * this. Unset, `now` stands in.
   */
  tickStartedAt?: Date | undefined;
  /*
   * Adaptive threshold sensitivity multiplier from AdaptiveAutonomyEvaluator
   * (>= 1.0; 1.0 = built-in baseline). Detectors scale their minimum spike /
   * drift ratio by this multiplier when > 1.0.
   */
  sensitivityMultiplier?: number | undefined;
  // Chronically dismissed finding fingerprints suppressed for this detector.
  suppressedFingerprints?: ReadonlyArray<string> | undefined;
}

/*
 * One deterministic finding a detector emits. The scanner turns candidates
 * into AIInsight rows (or refreshes the existing non-terminal insight
 * with the same fingerprint).
 */
export interface InsightCandidate {
  insightType: AIInsightType;
  // Stable dedupe key, e.g. "new-exception:<telemetryExceptionId>".
  fingerprint: string;
  title: string;
  // The evidence rendered as markdown — real numbers, no LLM output.
  detailMarkdown: string;
  severity: AIInsightSeverity;
  serviceName?: string | undefined;
  telemetryServiceId?: ObjectID | undefined;
  telemetryExceptionId?: ObjectID | undefined;
  traceId?: string | undefined;
  metricName?: string | undefined;
  evidence: AIInsightEvidence;
}

/*
 * A look that runs less often than every scan: once in each period of
 * `everyMinutes`, the periods starting `offsetMinutes` after midnight UTC
 * (InsightScanSchedule claims each period once per project).
 */
export interface InsightLookSchedule {
  everyMinutes: number;
  offsetMinutes: number;
}

// One deterministic sensor. Implementations live in ./Detectors/.
export interface InsightDetector {
  insightType: AIInsightType;
  /*
   * How often it looks, when less often than every scan: the scanner runs
   * it on the project's first scan of each period (InsightScanSchedule).
   * Absent: on every scan.
   */
  look?: InsightLookSchedule | undefined;
  detect(context: InsightScanContext): Promise<Array<InsightCandidate>>;
}
