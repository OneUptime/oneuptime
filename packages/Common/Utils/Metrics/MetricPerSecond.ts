import AggregationInterval from "../../Types/BaseDatabase/AggregationInterval";
import AggregationIntervalUtil from "../../Types/BaseDatabase/AggregationIntervalUtil";

export interface MetricPerSecondPoint {
  x: Date;
  y: number;
}

/*
 * One line's points per second, for a query that is converted to a rate
 * (MetricQueryConfigData.transformAsRate): what a chart draws, and what a
 * Value widget works its number out from.
 *
 * OTel hostmetrics emits metrics like `system.disk.io` and
 * `system.network.io` as cumulative counters (bytes since process start).
 * Plotting the raw value gives a monotonically-growing line that's hard to
 * read, so each point becomes how fast the counter grew since the point
 * before it: `(yi - y(i-1)) / Δt`. Negative deltas — which happen when the
 * agent restarts and the counter resets to 0 — clamp to 0 so the line
 * doesn't show a spurious dive.
 *
 * The Sum and the Count of a histogram are no such readings: each is what
 * was measured in its step already (AggregatedResult.measuredPer), so its
 * rate is that amount over the length of the step.
 */
export default function getPerSecondPoints(data: {
  points: Array<MetricPerSecondPoint>;
  measuredPer: AggregationInterval | undefined;
}): Array<MetricPerSecondPoint> {
  const measuredPer: AggregationInterval | undefined = data.measuredPer;

  if (measuredPer) {
    return data.points.map(
      (point: MetricPerSecondPoint): MetricPerSecondPoint => {
        const end: Date = AggregationIntervalUtil.getBucketEnd({
          bucketStart: point.x,
          interval: measuredPer,
          timezone: AggregationIntervalUtil.getListedReaderTimezone(),
        });
        const seconds: number = (end.getTime() - point.x.getTime()) / 1000;
        return { x: point.x, y: point.y / seconds };
      },
    );
  }

  const sortedPoints: Array<MetricPerSecondPoint> = [...data.points].sort(
    (a: MetricPerSecondPoint, b: MetricPerSecondPoint): number => {
      return a.x.getTime() - b.x.getTime();
    },
  );
  const ratePoints: Array<MetricPerSecondPoint> = [];

  for (let i: number = 1; i < sortedPoints.length; i++) {
    const current: MetricPerSecondPoint = sortedPoints[i]!;
    const prev: MetricPerSecondPoint = sortedPoints[i - 1]!;
    const dtSeconds: number = (current.x.getTime() - prev.x.getTime()) / 1000;
    if (dtSeconds <= 0) {
      continue;
    }
    const delta: number = current.y - prev.y;
    ratePoints.push({ x: current.x, y: delta < 0 ? 0 : delta / dtSeconds });
  }

  return ratePoints;
}
