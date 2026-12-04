import {
  PROMQL_METRIC_NAME_LABEL,
  PromQLLabelMatcher,
} from "../../../Utils/PromQL/PromQLAst";
import { PromQLSeries } from "../../../Utils/PromQL/PromQLEngineTypes";
import {
  PromQLLabels,
  PromQLLabelsTest,
  compilePromQLMatchers,
  formatPromQLValue,
  promQLLabelsKey,
} from "../../../Utils/PromQL/PromQLLabels";
import {
  PromQLLabelsWithOrigins,
  PromQLMetricRequest,
  PromQLSeriesKind,
  attributesToPromQLLabels,
  attributesToPromQLLabelsWithOrigins,
} from "../../../Utils/PromQL/PromQLMetricNames";
import PromQLLabelOrigins from "../../../Utils/PromQL/PromQLLabelOrigins";
import { assignOwnValues } from "../../../Utils/LookupTable";

/*
 * Turns OneUptime's metric rows into PromQL series (issue #6796).
 *
 * One OpenTelemetry point becomes the Prometheus samples it stands for: a
 * gauge or sum is one sample, a histogram its cumulative buckets, count and
 * sum, a summary its quantiles, count and sum. Delta temporality is added up
 * into a running total, so rate() and increase() read a delta counter the
 * way they read a cumulative one.
 *
 * Pure, so the ClickHouse reader (PromQLMetricSeriesSource) and its tests
 * share it.
 *
 * A series' labels are made once, not once a point (#12691). The reader
 * hands every point of a series the series' one attributes object
 * (parsePromQLMetricRows), and promQLSeriesFromRows keeps what it made from
 * each attributes object - its labels, and the series each of its rows went
 * to - for the next row that carries it. A 3-hour range query over 768
 * request counters reads 568,320 points: their labels were made 740 times
 * each.
 */

export interface PromQLMetricRow {
  name: string;
  metricPointType: string | undefined;
  aggregationTemporality: string | undefined;
  /*
   * Shared by every point of a series the grouped read answers, so it is
   * read, never changed.
   */
  attributes: Record<string, unknown>;
  timestampMs: number;
  value: number | undefined;
  count: number | undefined;
  sum: number | undefined;
  // Read, never changed: a point with none shares one empty list.
  bucketCounts: ReadonlyArray<number>;
  explicitBounds: ReadonlyArray<number>;
  summaryQuantiles: ReadonlyArray<number>;
  summaryValues: ReadonlyArray<number>;
}

// The list of a point that has none: most points, a gauge's or a sum's.
const NO_NUMBERS: ReadonlyArray<number> = Object.freeze([]);

const toNumber: (value: unknown) => number | undefined = (
  value: unknown,
): number | undefined => {
  if (value === null || value === undefined || value === "") {
    return undefined;
  }

  const number: number = typeof value === "number" ? value : Number(value);
  return Number.isNaN(number) && value !== "NaN" ? undefined : number;
};

const toNumberArray: (value: unknown) => ReadonlyArray<number> = (
  value: unknown,
): ReadonlyArray<number> => {
  if (!Array.isArray(value) || value.length === 0) {
    return NO_NUMBERS;
  }

  return value.map((item: unknown): number => {
    return toNumber(item) ?? 0;
  });
};

// A column of a series' points, or no points' worth when it is not a list.
const toList: (value: unknown) => ReadonlyArray<unknown> = (
  value: unknown,
): ReadonlyArray<unknown> => {
  return Array.isArray(value) ? value : NO_NUMBERS;
};

const toAttributes: (value: unknown) => Record<string, unknown> = (
  value: unknown,
): Record<string, unknown> => {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
};

const toText: (value: unknown) => string | undefined = (
  value: unknown,
): string | undefined => {
  if (value === null || value === undefined) {
    return undefined;
  }

  return String(value);
};

// One row as ClickHouse answers it in JSON, read defensively.
export const parsePromQLMetricRow: (
  row: Record<string, unknown>,
) => PromQLMetricRow = (row: Record<string, unknown>): PromQLMetricRow => {
  return {
    name: toText(row["name"]) || "",
    metricPointType: toText(row["metricPointType"]),
    aggregationTemporality: toText(row["aggregationTemporality"]),
    attributes: toAttributes(row["attributes"]),
    timestampMs: toNumber(row["timestampMs"]) ?? 0,
    value: toNumber(row["value"]),
    count: toNumber(row["count"]),
    sum: toNumber(row["sum"]),
    bucketCounts: toNumberArray(row["bucketCounts"]),
    explicitBounds: toNumberArray(row["explicitBounds"]),
    summaryQuantiles: toNumberArray(row["summaryQuantiles"]),
    summaryValues: toNumberArray(row["summaryValues"]),
  };
};

/*
 * The points one row of an answer holds, each read as parsePromQLMetricRow
 * reads a point (#12691). The metric table's read
 * (buildPromQLMetricRowsStatement) answers a row per series: its name,
 * point type, temporality and attributes once, and each column of its
 * points as a list - `timestampsMs`, `values`, `counts`, `sums`, and a list
 * a point for the histogram's and summary's columns, which are empty when
 * none of its points has one. Every point shares the series' one
 * attributes object. Any other row is one point (the mutable metrics'
 * read, a test's).
 */
export const parsePromQLMetricRows: (
  row: Record<string, unknown>,
) => Array<PromQLMetricRow> = (
  row: Record<string, unknown>,
): Array<PromQLMetricRow> => {
  const timestamps: unknown = row["timestampsMs"];

  if (!Array.isArray(timestamps)) {
    return [parsePromQLMetricRow(row)];
  }

  const name: string = toText(row["name"]) || "";
  const metricPointType: string | undefined = toText(row["metricPointType"]);
  const aggregationTemporality: string | undefined = toText(
    row["aggregationTemporality"],
  );
  const attributes: Record<string, unknown> = toAttributes(row["attributes"]);
  const values: ReadonlyArray<unknown> = toList(row["values"]);
  const counts: ReadonlyArray<unknown> = toList(row["counts"]);
  const sums: ReadonlyArray<unknown> = toList(row["sums"]);
  const bucketCounts: ReadonlyArray<unknown> = toList(row["bucketCounts"]);
  const explicitBounds: ReadonlyArray<unknown> = toList(row["explicitBounds"]);
  const summaryQuantiles: ReadonlyArray<unknown> = toList(
    row["summaryQuantiles"],
  );
  const summaryValues: ReadonlyArray<unknown> = toList(row["summaryValues"]);
  const points: Array<PromQLMetricRow> = [];

  for (let index: number = 0; index < timestamps.length; index++) {
    points.push({
      name,
      metricPointType,
      aggregationTemporality,
      attributes,
      timestampMs: toNumber(timestamps[index]) ?? 0,
      value: toNumber(values[index]),
      count: toNumber(counts[index]),
      sum: toNumber(sums[index]),
      bucketCounts: toNumberArray(bucketCounts[index]),
      explicitBounds: toNumberArray(explicitBounds[index]),
      summaryQuantiles: toNumberArray(summaryQuantiles[index]),
      summaryValues: toNumberArray(summaryValues[index]),
    });
  }

  return points;
};

interface SeriesBuilder {
  labels: PromQLLabels;
  timestampsMs: Array<number>;
  values: Array<number>;
  // When it was marked stale, ascending (PromQLSeries.staleTimestampsMs).
  staleTimestampsMs: Array<number>;
  // The running total of a delta series.
  total: number;
}

/*
 * A stale marker's row: no value and no count (MetricRecordedValue,
 * #11647). Its series ended at its time, so every series it would have
 * given a sample - a gauge's or sum's, a histogram's buckets, count and sum,
 * a summary's quantiles, count and sum - is marked stale there, as
 * Prometheus marks each series a failed scrape had.
 */
const isStaleMarkerRow: (row: PromQLMetricRow) => boolean = (
  row: PromQLMetricRow,
): boolean => {
  return row.value === undefined && row.count === undefined;
};

const isDelta: (row: PromQLMetricRow) => boolean = (
  row: PromQLMetricRow,
): boolean => {
  return row.aggregationTemporality === "Delta";
};

/*
 * The `le` and `quantile` a gauge's or sum's own attributes carry. A
 * histogram's and a summary's points have these labels made for them, so
 * attributesToPromQLLabels never takes them from an attribute; but a
 * classic histogram or summary sent as its series (Prometheus remote
 * write, an exporter's _bucket and quantile series) is stored as sums and
 * gauges that carry them as attributes, and without them every bucket of a
 * series would be one series, and histogram_quantile would read none.
 */
const OWN_SERIES_LABELS: ReadonlyArray<string> = ["le", "quantile"];

const ownSeriesLabels: (attributes: Record<string, unknown>) => PromQLLabels = (
  attributes: Record<string, unknown>,
): PromQLLabels => {
  const labels: PromQLLabels = {};

  for (const label of OWN_SERIES_LABELS) {
    if (!Object.prototype.hasOwnProperty.call(attributes, label)) {
      continue;
    }

    const value: unknown = attributes[label];

    if (value === null || value === undefined) {
      continue;
    }

    const text: string = typeof value === "string" ? value : String(value);

    if (text.length > 0) {
      labels[label] = text;
    }
  }

  return labels;
};

/*
 * What the rows that carry one attributes object share (#12691), made the
 * first time one of them is read: the labels the attributes make (with
 * their origins, when asked), and the series - or null where the matchers
 * drop it - each series name and extra labels of its rows went to. Labels
 * are made from the attributes, the series name and the extra labels only,
 * so a series found once is the series every later row of the same object
 * goes to.
 */
interface AttributesLabels {
  labels: PromQLLabels;
  withOrigins: PromQLLabelsWithOrigins | null;
  // The `le` and `quantile` the attributes carry (ownSeriesLabels), with their key.
  ownLabels: PromQLLabels;
  ownLabelsKey: string;
  /*
   * Whether its labels' origins are recorded: once is all it takes, as
   * recording the same labels and origins again changes nothing.
   */
  isRecorded: boolean;
  // By series name, then by the extra labels' key (promQLLabelsKey).
  builders: Map<string, Map<string, SeriesBuilder | null>>;
}

/*
 * Rows oldest first, rows of one time in the order they came - as a stable
 * sort by time leaves them: delta totals add up in time order, the later
 * of two rows at one time wins, and series are listed in the order their
 * first rows came.
 *
 * Sorting the rows themselves calls back into JavaScript for every
 * comparison, and reads both rows wherever they lie in memory: 3.9 million
 * times for the 568,320 points of a 3-hour query over 768 series, a
 * quarter of a second longer than this (#12691). So a read's rows are
 * sorted as numbers, which sort natively: each row's key is its time after
 * the oldest row's, times the number of rows, plus its place - one key a
 * row, in the order the stable sort gives, and exact while the largest is
 * a safe integer, for a million rows over 104 days. Rows with a time that
 * is no whole number, or too many over too long, are sorted the way they
 * always were.
 */
const inTimeOrder: (
  rows: ReadonlyArray<PromQLMetricRow>,
) => Array<PromQLMetricRow> = (
  rows: ReadonlyArray<PromQLMetricRow>,
): Array<PromQLMetricRow> => {
  const count: number = rows.length;
  let oldest: number = Infinity;
  let newest: number = -Infinity;

  for (const row of rows) {
    if (!Number.isSafeInteger(row.timestampMs)) {
      oldest = NaN;
      break;
    }

    oldest = Math.min(oldest, row.timestampMs);
    newest = Math.max(newest, row.timestampMs);
  }

  if (
    count === 0 ||
    Number.isNaN(oldest) ||
    (newest - oldest + 1) * count > Number.MAX_SAFE_INTEGER
  ) {
    return [...rows].sort((a: PromQLMetricRow, b: PromQLMetricRow): number => {
      return a.timestampMs - b.timestampMs;
    });
  }

  const keys: Float64Array = new Float64Array(count);

  for (let index: number = 0; index < count; index++) {
    keys[index] = (rows[index]!.timestampMs - oldest) * count + index;
  }

  // A typed array sorts by value, without a comparison function.
  keys.sort();

  const sorted: Array<PromQLMetricRow> = [];

  for (const key of keys) {
    sorted.push(rows[key % count]!);
  }

  return sorted;
};

/*
 * The series a set of rows holds for the requests, keeping only the series
 * whose labels satisfy every matcher, and only samples after `startTimeMs`
 * and up to `endTimeMs`. Told where (labelOrigins), it also records which
 * attributes made each label of every row a kept series was read from, so
 * a series the expression returns can be read back to them (#10559).
 */
export const promQLSeriesFromRows: (data: {
  rows: Array<PromQLMetricRow>;
  requests: Array<PromQLMetricRequest>;
  matchers: Array<PromQLLabelMatcher>;
  startTimeMs: number;
  endTimeMs: number;
  labelOrigins?: PromQLLabelOrigins | undefined;
}) => Array<PromQLSeries> = (data: {
  rows: Array<PromQLMetricRow>;
  requests: Array<PromQLMetricRequest>;
  matchers: Array<PromQLLabelMatcher>;
  startTimeMs: number;
  endTimeMs: number;
  labelOrigins?: PromQLLabelOrigins | undefined;
}): Array<PromQLSeries> => {
  const requestsByName: Map<string, Array<PromQLMetricRequest>> = new Map();

  for (const request of data.requests) {
    const list: Array<PromQLMetricRequest> =
      requestsByName.get(request.storedName) || [];
    list.push(request);
    requestsByName.set(request.storedName, list);
  }

  // Oldest first: delta totals add up in time order.
  const rows: Array<PromQLMetricRow> = inTimeOrder(data.rows);

  const builders: Map<string, SeriesBuilder> = new Map();
  // The matchers' patterns, compiled once for every label set below.
  const accepts: PromQLLabelsTest = compilePromQLMatchers(data.matchers);
  // Label sets already checked against the matchers, by key.
  const accepted: Map<string, boolean> = new Map();
  // What each attributes object's rows share (AttributesLabels).
  const attributesLabels: Map<
    Record<string, unknown>,
    AttributesLabels
  > = new Map();

  // The labels a row's attributes make, made once for its attributes object.
  const attributesLabelsOf: (
    attributes: Record<string, unknown>,
  ) => AttributesLabels = (
    attributes: Record<string, unknown>,
  ): AttributesLabels => {
    let known: AttributesLabels | undefined = attributesLabels.get(attributes);

    if (!known) {
      // With their origins only when asked: the PromQL tab and Grafana read none.
      const withOrigins: PromQLLabelsWithOrigins | null = data.labelOrigins
        ? attributesToPromQLLabelsWithOrigins(attributes)
        : null;
      const ownLabels: PromQLLabels = ownSeriesLabels(attributes);

      known = {
        labels: withOrigins
          ? withOrigins.labels
          : attributesToPromQLLabels(attributes),
        withOrigins,
        ownLabels,
        ownLabelsKey: promQLLabelsKey(ownLabels),
        isRecorded: false,
        builders: new Map(),
      };
      attributesLabels.set(attributes, known);
    }

    return known;
  };

  // The series a row's labels name, or null when the matchers drop it.
  const builderFor: (
    seriesName: string,
    base: AttributesLabels,
    extraLabels: PromQLLabels,
  ) => SeriesBuilder | null = (
    seriesName: string,
    base: AttributesLabels,
    extraLabels: PromQLLabels,
  ): SeriesBuilder | null => {
    let byExtraLabels: Map<string, SeriesBuilder | null> | undefined =
      base.builders.get(seriesName);

    if (!byExtraLabels) {
      byExtraLabels = new Map();
      base.builders.set(seriesName, byExtraLabels);
    }

    const extraKey: string =
      extraLabels === base.ownLabels
        ? base.ownLabelsKey
        : promQLLabelsKey(extraLabels);
    const known: SeriesBuilder | null | undefined = byExtraLabels.get(extraKey);

    if (known !== undefined) {
      return known;
    }

    // Own keys: a row's attribute may be a label named __proto__.
    const labels: PromQLLabels = assignOwnValues<string>(
      {},
      base.labels,
      extraLabels,
    );
    labels[PROMQL_METRIC_NAME_LABEL] = seriesName;
    const key: string = promQLLabelsKey(labels);
    let isAccepted: boolean | undefined = accepted.get(key);

    if (isAccepted === undefined) {
      isAccepted = accepts(labels);
      accepted.set(key, isAccepted);
    }

    let builder: SeriesBuilder | null = null;

    if (isAccepted) {
      builder = builders.get(key) || null;

      if (!builder) {
        builder = {
          labels,
          timestampsMs: [],
          values: [],
          staleTimestampsMs: [],
          total: 0,
        };
        builders.set(key, builder);
      }
    }

    byExtraLabels.set(extraKey, builder);
    return builder;
  };

  // Whether a time is one a series keeps: after the window's start, up to its end.
  const isInWindow: (timestampMs: number) => boolean = (
    timestampMs: number,
  ): boolean => {
    return timestampMs > data.startTimeMs && timestampMs <= data.endTimeMs;
  };

  /*
   * One sample of a series. Whether the matchers keep the series, which a
   * row's labels are recorded for (labelOrigins) - whatever its time.
   */
  const push: (
    seriesName: string,
    base: AttributesLabels,
    extraLabels: PromQLLabels,
    timestampMs: number,
    value: number,
    accumulate: boolean,
  ) => boolean = (
    seriesName: string,
    base: AttributesLabels,
    extraLabels: PromQLLabels,
    timestampMs: number,
    value: number,
    accumulate: boolean,
  ): boolean => {
    const builder: SeriesBuilder | null = builderFor(
      seriesName,
      base,
      extraLabels,
    );

    if (!builder) {
      return false;
    }

    let sampleValue: number = value;

    if (accumulate) {
      builder.total += value;
      sampleValue = builder.total;
    }

    // A window's edges bound what is kept, after delta totals have added up.
    if (!isInWindow(timestampMs)) {
      return true;
    }

    const lastStale: number = builder.staleTimestampsMs.length - 1;

    // A marker at this time came first: the later row, this sample, wins.
    if (
      lastStale >= 0 &&
      builder.staleTimestampsMs[lastStale] === timestampMs
    ) {
      builder.staleTimestampsMs.pop();
    }

    const last: number = builder.timestampsMs.length - 1;

    // Two points at one time are one sample: the later row wins.
    if (last >= 0 && builder.timestampsMs[last] === timestampMs) {
      builder.values[last] = sampleValue;
      return true;
    }

    builder.timestampsMs.push(timestampMs);
    builder.values.push(sampleValue);
    return true;
  };

  /*
   * A series marked stale at a time (isStaleMarkerRow): it has no value
   * from then until its next sample. A delta series' total is left as it
   * was, for the samples after it to add to.
   */
  const markStale: (
    seriesName: string,
    base: AttributesLabels,
    extraLabels: PromQLLabels,
    timestampMs: number,
  ) => boolean = (
    seriesName: string,
    base: AttributesLabels,
    extraLabels: PromQLLabels,
    timestampMs: number,
  ): boolean => {
    const builder: SeriesBuilder | null = builderFor(
      seriesName,
      base,
      extraLabels,
    );

    if (!builder) {
      return false;
    }

    if (!isInWindow(timestampMs)) {
      return true;
    }

    const last: number = builder.timestampsMs.length - 1;

    // A sample at this time came first: the later row, the marker, wins.
    if (last >= 0 && builder.timestampsMs[last] === timestampMs) {
      builder.timestampsMs.pop();
      builder.values.pop();
    }

    const lastStale: number = builder.staleTimestampsMs.length - 1;

    if (lastStale < 0 || builder.staleTimestampsMs[lastStale] !== timestampMs) {
      builder.staleTimestampsMs.push(timestampMs);
    }

    return true;
  };

  /*
   * Every series a stale marker's row would have given a sample, for each
   * request, marked stale at its time.
   */
  const markRowStale: (
    row: PromQLMetricRow,
    requests: Array<PromQLMetricRequest>,
    base: AttributesLabels,
    pointType: string,
  ) => boolean = (
    row: PromQLMetricRow,
    requests: Array<PromQLMetricRequest>,
    base: AttributesLabels,
    pointType: string,
  ): boolean => {
    const isDistribution: boolean =
      pointType === "Histogram" ||
      pointType === "ExponentialHistogram" ||
      pointType === "Summary";
    let isKept: boolean = false;

    for (const request of requests) {
      switch (request.kind) {
        case PromQLSeriesKind.Value: {
          if (pointType === "Gauge" || pointType === "Sum") {
            isKept =
              markStale(
                request.seriesName,
                base,
                base.ownLabels,
                row.timestampMs,
              ) || isKept;
          } else if (pointType === "Summary") {
            for (const quantile of row.summaryQuantiles) {
              isKept =
                markStale(
                  request.seriesName,
                  base,
                  { quantile: formatPromQLValue(quantile) },
                  row.timestampMs,
                ) || isKept;
            }
          }
          break;
        }
        case PromQLSeriesKind.Bucket: {
          if (pointType !== "Histogram") {
            break;
          }

          const bounds: Array<string> = row.explicitBounds.map(
            (bound: number): string => {
              return formatPromQLValue(bound);
            },
          );

          for (const le of [...bounds, "+Inf"]) {
            isKept =
              markStale(request.seriesName, base, { le }, row.timestampMs) ||
              isKept;
          }
          break;
        }
        case PromQLSeriesKind.Count:
        case PromQLSeriesKind.Sum: {
          if (isDistribution) {
            isKept =
              markStale(request.seriesName, base, {}, row.timestampMs) ||
              isKept;
          }
          break;
        }
      }
    }

    return isKept;
  };

  /*
   * Only the rows of series the selector keeps: what the expression read.
   * Once for each attributes object: its labels and origins are the same
   * for every row that carries it.
   */
  const recordOrigins: (base: AttributesLabels, isKept: boolean) => void = (
    base: AttributesLabels,
    isKept: boolean,
  ): void => {
    if (base.withOrigins && isKept && !base.isRecorded) {
      data.labelOrigins!.record(base.withOrigins);
      base.isRecorded = true;
    }
  };

  for (const row of rows) {
    const requests: Array<PromQLMetricRequest> | undefined = requestsByName.get(
      row.name,
    );

    if (!requests) {
      continue;
    }

    const base: AttributesLabels = attributesLabelsOf(row.attributes);
    const pointType: string = row.metricPointType || "Gauge";
    const delta: boolean = isDelta(row);
    let isKept: boolean = false;

    if (isStaleMarkerRow(row)) {
      recordOrigins(base, markRowStale(row, requests, base, pointType));
      continue;
    }

    for (const request of requests) {
      switch (request.kind) {
        case PromQLSeriesKind.Value: {
          if (pointType === "Gauge" || pointType === "Sum") {
            if (row.value !== undefined) {
              isKept =
                push(
                  request.seriesName,
                  base,
                  base.ownLabels,
                  row.timestampMs,
                  row.value,
                  pointType === "Sum" && delta,
                ) || isKept;
            }
          } else if (pointType === "Summary") {
            for (
              let index: number = 0;
              index < row.summaryQuantiles.length;
              index++
            ) {
              const quantile: number = row.summaryQuantiles[index]!;
              const value: number | undefined = row.summaryValues[index];

              if (value !== undefined) {
                isKept =
                  push(
                    request.seriesName,
                    base,
                    { quantile: formatPromQLValue(quantile) },
                    row.timestampMs,
                    value,
                    false,
                  ) || isKept;
              }
            }
          }
          break;
        }
        case PromQLSeriesKind.Bucket: {
          if (pointType !== "Histogram" || row.bucketCounts.length === 0) {
            break;
          }

          // OpenTelemetry counts per bucket; Prometheus counts up to `le`.
          let cumulative: number = 0;

          for (
            let index: number = 0;
            index < row.bucketCounts.length;
            index++
          ) {
            cumulative += row.bucketCounts[index]!;
            const bound: number | undefined = row.explicitBounds[index];
            const le: string =
              bound === undefined || index >= row.explicitBounds.length
                ? "+Inf"
                : formatPromQLValue(bound);

            isKept =
              push(
                request.seriesName,
                base,
                { le },
                row.timestampMs,
                cumulative,
                delta,
              ) || isKept;
          }

          // A histogram whose counts stop short of +Inf still has its total.
          if (row.bucketCounts.length <= row.explicitBounds.length) {
            isKept =
              push(
                request.seriesName,
                base,
                { le: "+Inf" },
                row.timestampMs,
                row.count ?? cumulative,
                delta,
              ) || isKept;
          }
          break;
        }
        case PromQLSeriesKind.Count: {
          if (
            (pointType === "Histogram" ||
              pointType === "ExponentialHistogram" ||
              pointType === "Summary") &&
            row.count !== undefined
          ) {
            isKept =
              push(
                request.seriesName,
                base,
                {},
                row.timestampMs,
                row.count,
                delta,
              ) || isKept;
          }
          break;
        }
        case PromQLSeriesKind.Sum: {
          if (
            pointType === "Histogram" ||
            pointType === "ExponentialHistogram" ||
            pointType === "Summary"
          ) {
            const sum: number | undefined = row.sum ?? row.value;

            if (sum !== undefined) {
              isKept =
                push(
                  request.seriesName,
                  base,
                  {},
                  row.timestampMs,
                  sum,
                  delta,
                ) || isKept;
            }
          }
          break;
        }
      }
    }

    recordOrigins(base, isKept);
  }

  const series: Array<PromQLSeries> = [];

  for (const builder of builders.values()) {
    // A series the window holds only markers of has nothing to read.
    if (builder.values.length > 0) {
      series.push({
        labels: builder.labels,
        timestampsMs: builder.timestampsMs,
        values: builder.values,
        ...(builder.staleTimestampsMs.length > 0
          ? { staleTimestampsMs: builder.staleTimestampsMs }
          : {}),
      });
    }
  }

  return series;
};
