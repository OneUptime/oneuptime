import { INSIGHT_SCAN_EVERY_MINUTES } from "../../../../../Types/AI/TelemetryAi";
import { InsightScanContext } from "./Types";

/*
 * A detector whose finding moves by the day - a week's average against the
 * week before's - looks once a day, not on all ninety-six of the scanner's
 * ticks, which would read the same weeks again every fifteen minutes.
 *
 * Its look is the scanner's first tick of the detector's hour (UTC). Workers
 * stagger the scanner's cron by a few minutes (RunCron), which still starts
 * exactly one tick in an hour's first INSIGHT_SCAN_EVERY_MINUTES. The tick
 * is judged by when its sweep over every project began, not by each
 * project's own clock: a long sweep reaches its last projects after the
 * window has closed, and by their own clock they would miss the look every
 * day.
 */

// The clock a tick-gated detector decides by: the sweep's start, else now.
export function getInsightScanTickTime(context: InsightScanContext): Date {
  return context.tickStartedAt || context.now;
}

// Whether this tick is a once-a-day detector's look, at its hour (UTC).
export function isDailyInsightScanTick(
  context: InsightScanContext,
  hourInUtc: number,
): boolean {
  const tick: Date = getInsightScanTickTime(context);

  return (
    tick.getUTCHours() === hourInUtc &&
    tick.getUTCMinutes() < INSIGHT_SCAN_EVERY_MINUTES
  );
}
