/*
 * A stand-in for the metric aggregate endpoint (AnalyticsModelAPI.aggregate)
 * that answers from raw datapoints, grouped as the server groups them
 * (#12428). Not a test file itself (no .test. in the name), so jest does not
 * run it.
 *
 *   - `groupByAttributeKeys`: one series for each combination of those
 *     keys' values (a missing key reads ""). Each row carries exactly those
 *     keys, as MetricService answers.
 *   - `groupBy: { attributes: true }`: one series for each distinct
 *     attribute map. Each row carries the series' whole map.
 *   - Neither: one series, with no attributes.
 *
 * In "whole-map" mode, every read grouped by keys is answered as the
 * overviews asked before #12428: grouped by each series' whole map
 * (`groupBy: { attributes: true }`), a row a minute - the Kubernetes
 * allocatable reads asked for the whole window (`aggregationInterval:
 * "Total"`) only since. A page drawn once in each mode from the same
 * datapoints shows whether grouping by the keys it reads changes anything
 * it draws.
 *
 * Buckets are a minute, as the server's are for a window of up to 3 hours,
 * or the whole window for `aggregationInterval: "Total"`. Rows come newest
 * first, cut at `limit`.
 */

export interface RawMetricPoint {
  name: string;
  time: Date;
  value: number;
  attributes: Record<string, string>;
}

export type MetricGroupingMode = "as-asked" | "whole-map";

export interface AggregateRequestShape {
  query: {
    name?: string;
    attributes?: Record<string, unknown>;
  };
  aggregationType: string;
  startTimestamp: Date | string;
  endTimestamp: Date | string;
  limit?: number;
  groupBy?: { attributes?: boolean } | undefined;
  groupByAttributeKeys?: Array<string> | undefined;
  aggregationInterval?: string | undefined;
}

export interface AnsweredAggregate {
  request: AggregateRequestShape;
  rows: Array<Record<string, unknown>>;
  // The answer's rows as JSON text, uncompressed.
  bytes: number;
}

const MINUTE_MS: number = 60_000;

function aggregate(type: string, values: Array<number>): number {
  switch (type) {
    case "Max":
      return Math.max(...values);
    case "Min":
      return Math.min(...values);
    case "Sum":
      return values.reduce((sum: number, value: number): number => {
        return sum + value;
      }, 0);
    case "Count":
      return values.length;
    case "Avg":
      return (
        values.reduce((sum: number, value: number): number => {
          return sum + value;
        }, 0) / values.length
      );
    default:
      throw new Error(`The fixture does not aggregate ${type}.`);
  }
}

function canonicalMap(attributes: Record<string, string>): string {
  return JSON.stringify(
    Object.keys(attributes)
      .sort()
      .map((key: string): [string, string] => {
        return [key, attributes[key]!];
      }),
  );
}

export default class MetricAggregateFixture {
  public points: Array<RawMetricPoint> = [];
  public mode: MetricGroupingMode = "as-asked";
  public answered: Array<AnsweredAggregate> = [];

  public answer(request: AggregateRequestShape): {
    data: Array<Record<string, unknown>>;
  } {
    const start: number = new Date(request.startTimestamp).getTime();
    const end: number = new Date(request.endTimestamp).getTime();
    const filters: Record<string, unknown> = request.query.attributes || {};

    const matching: Array<RawMetricPoint> = this.points.filter(
      (point: RawMetricPoint): boolean => {
        if (point.name !== request.query.name) {
          return false;
        }

        const time: number = point.time.getTime();

        if (time < start || time > end) {
          return false;
        }

        return Object.entries(filters).every(
          ([key, value]: [string, unknown]): boolean => {
            return point.attributes[key] === String(value);
          },
        );
      },
    );

    const keys: Array<string> = request.groupByAttributeKeys || [];
    const isGrouped: boolean =
      keys.length > 0 || Boolean(request.groupBy?.attributes);
    const byWholeMap: boolean =
      isGrouped && (this.mode === "whole-map" || keys.length === 0);

    const seriesAttributes: (
      point: RawMetricPoint,
    ) => Record<string, string> = (
      point: RawMetricPoint,
    ): Record<string, string> => {
      if (!isGrouped) {
        return {};
      }

      if (byWholeMap) {
        return { ...point.attributes };
      }

      const picked: Record<string, string> = {};

      for (const key of keys) {
        picked[key] = point.attributes[key] ?? "";
      }

      return picked;
    };

    const isTotal: boolean =
      request.aggregationInterval === "Total" &&
      !(this.mode === "whole-map" && keys.length > 0);

    const groups: Map<
      string,
      {
        bucket: number;
        attributes: Record<string, string>;
        values: Array<number>;
      }
    > = new Map();

    for (const point of matching) {
      const attributes: Record<string, string> = seriesAttributes(point);
      const bucket: number = isTotal
        ? start
        : Math.floor(point.time.getTime() / MINUTE_MS) * MINUTE_MS;
      const id: string = `${bucket}|${canonicalMap(attributes)}`;

      let group:
        | {
            bucket: number;
            attributes: Record<string, string>;
            values: Array<number>;
          }
        | undefined = groups.get(id);

      if (!group) {
        group = { bucket, attributes, values: [] };
        groups.set(id, group);
      }

      group.values.push(point.value);
    }

    const rows: Array<Record<string, unknown>> = Array.from(groups.values())
      .sort(
        (
          a: { bucket: number; attributes: Record<string, string> },
          b: { bucket: number; attributes: Record<string, string> },
        ): number => {
          if (a.bucket !== b.bucket) {
            return b.bucket - a.bucket;
          }

          return canonicalMap(a.attributes).localeCompare(
            canonicalMap(b.attributes),
          );
        },
      )
      .slice(0, request.limit ?? Number.MAX_SAFE_INTEGER)
      .map(
        (group: {
          bucket: number;
          attributes: Record<string, string>;
          values: Array<number>;
        }): Record<string, unknown> => {
          const row: Record<string, unknown> = {
            timestamp: new Date(group.bucket),
            value: aggregate(request.aggregationType, group.values),
          };

          if (isGrouped) {
            row["attributes"] = group.attributes;
          }

          return row;
        },
      );

    this.answered.push({
      request,
      rows,
      bytes: JSON.stringify(rows).length,
    });

    return { data: rows };
  }

  // The uncompressed size of every answer to a read of `metricName`.
  public bytesOf(metricName: string): number {
    return this.answered
      .filter((answered: AnsweredAggregate): boolean => {
        return answered.request.query.name === metricName;
      })
      .reduce((total: number, answered: AnsweredAggregate): number => {
        return total + answered.bytes;
      }, 0);
  }
}
