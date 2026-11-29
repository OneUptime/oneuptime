jest.mock("Common/Server/Utils/PasswordHash", () => {
  return {
    __esModule: true,
    default: class PasswordHashStub {},
  };
});

import OtelMetricsIngestService from "../../FeatureSet/Telemetry/Services/OtelMetricsIngestService";
import { TelemetryServiceMetadata } from "Common/Server/Services/OpenTelemetryIngestService";
import { MetricPointType } from "Common/Models/AnalyticsModels/Metric";
import { isMetricRowWithRecordedValue } from "Common/Types/AnalyticsDatabase/MetricRecordedValue";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import { describe, expect, jest, test } from "@jest/globals";

/*
 * A STALE MARKER IS STORED AS THE END OF ITS SERIES, WHATEVER ITS TYPE
 * (#11647).
 *
 * The Prometheus receiver sends a stale marker as a point flagged
 * NO_RECORDED_VALUE (flags 1) for each series of a target whose scrape
 * failed: a gauge's or a sum's with no asInt or asDouble, a histogram's and
 * a summary's with their plain count and sum left off the wire and their
 * buckets zeroed. Ingest read the missing plain fields as proto3's 0, so a
 * histogram's or a summary's marker was stored as a point of 0
 * observations - a counter reset to PromQL and an SLO, a bucket of real
 * zeros to every other read. Every marker is now stored with no value and
 * no count - the row every read leaves out (MetricRecordedValue) - its
 * bounds and quantiles kept so PromQL can name the series it ends. A real
 * point of 0, and one that flags anything else, is stored as before.
 */

type BuildMetricRow = (data: {
  datapoint: JSONObject;
  baseAttributes: JSONObject;
  projectId: ObjectID;
  primaryEntityId: ObjectID;
  serviceName: string;
  metricName: string;
  metricPointType: MetricPointType;
  serviceMetadata: TelemetryServiceMetadata;
}) => JSONObject;

const statics: Record<string, unknown> = OtelMetricsIngestService as unknown as Record<
  string,
  unknown
>;

const buildMetricRow: BuildMetricRow = (
  statics["buildMetricRow"] as (...args: Array<unknown>) => JSONObject
).bind(OtelMetricsIngestService) as unknown as BuildMetricRow;

const TIME: string = "1796032800000000000";

function rowOf(
  metricPointType: MetricPointType,
  datapoint: JSONObject,
): JSONObject {
  return buildMetricRow({
    datapoint: { timeUnixNano: TIME, attributes: [], ...datapoint },
    baseAttributes: { "service.name": "kube-state-metrics" },
    projectId: ObjectID.generate(),
    primaryEntityId: ObjectID.generate(),
    serviceName: "kube-state-metrics",
    metricName: "kube_deployment_status_replicas_available",
    metricPointType: metricPointType,
    serviceMetadata: {
      serviceName: "kube-state-metrics",
      primaryEntityId: ObjectID.generate(),
      primaryEntityType: ServiceType.OpenTelemetry,
    } as TelemetryServiceMetadata,
  });
}

// What a read keeps a row by, and the columns a marker must not fill.
function readingOf(row: JSONObject): JSONObject {
  return {
    holdsReading: isMetricRowWithRecordedValue({
      value: row["value"],
      count: row["count"],
    }),
    value: row["value"],
    count: row["count"],
    sum: row["sum"],
    min: row["min"],
    max: row["max"],
  };
}

const NO_READING: JSONObject = {
  holdsReading: false,
  value: null,
  count: null,
  sum: null,
  min: null,
  max: null,
};

describe("A stale marker's metric row", () => {
  test.each([MetricPointType.Gauge, MetricPointType.Sum])(
    "a %s's marker - flags 1, no asInt or asDouble - holds no reading",
    (metricPointType: MetricPointType) => {
      expect(readingOf(rowOf(metricPointType, { flags: 1 }))).toEqual(
        NO_READING,
      );
    },
  );

  test("a histogram's marker - its count and sum off the wire, its buckets zeroed - holds no reading, its bounds kept", () => {
    const row: JSONObject = rowOf(MetricPointType.Histogram, {
      flags: 1,
      explicitBounds: [0.1, 1, 10],
      bucketCounts: ["0", "0", "0", "0"],
    });

    expect(readingOf(row)).toEqual(NO_READING);
    expect(row["bucketCounts"]).toEqual([]);
    expect(row["explicitBounds"]).toEqual([0.1, 1, 10]);
  });

  test("before, the same histogram's marker read as a point of 0 observations: a reset of every counter it fed", () => {
    const row: JSONObject = rowOf(MetricPointType.Histogram, {
      explicitBounds: [0.1, 1, 10],
      bucketCounts: ["0", "0", "0", "0"],
    });

    // No flag: an idle histogram, counted 0, as proto3 reads its count.
    expect(row["count"]).toBe(0);
    expect(row["bucketCounts"]).toEqual([0, 0, 0, 0]);
  });

  test("a summary's marker - its quantiles' values NaN - holds no reading, its quantiles kept to name what it ends", () => {
    const row: JSONObject = rowOf(MetricPointType.Summary, {
      flags: 1,
      quantileValues: [
        { quantile: 0.5, value: "NaN" },
        { quantile: 0.99, value: "NaN" },
      ],
    });

    expect(readingOf(row)).toEqual(NO_READING);
    expect(row["summaryQuantiles"]).toEqual([0.5, 0.99]);
    expect(row["summaryValues"]).toEqual([]);
  });

  test("an exponential histogram's marker holds no reading and no buckets", () => {
    const row: JSONObject = rowOf(MetricPointType.ExponentialHistogram, {
      flags: 1,
      scale: 3,
      zeroCount: "0",
      positive: { offset: 2, bucketCounts: ["0", "0"] },
    });

    expect(readingOf(row)).toEqual(NO_READING);
    expect(row["positiveBucketCounts"]).toEqual([]);
    expect(row["zeroCount"]).toBe(0);
  });

  test("a marker that carries a value anyway is a marker: the flag says the value is not one", () => {
    expect(readingOf(rowOf(MetricPointType.Gauge, { flags: 1, asDouble: 7 }))).toEqual(
      NO_READING,
    );
  });

  describe("what stays a reading", () => {
    test("a gauge's real 0", () => {
      expect(readingOf(rowOf(MetricPointType.Gauge, { asInt: "0" }))).toEqual({
        ...NO_READING,
        holdsReading: true,
        value: 0,
      });
    });

    test("a point that flags anything but NO_RECORDED_VALUE", () => {
      expect(
        readingOf(rowOf(MetricPointType.Gauge, { flags: 2, asDouble: 3.5 })),
      ).toMatchObject({ holdsReading: true, value: 3.5 });
    });

    test("a summary of no observations: count and sum 0, as proto3 reads them", () => {
      expect(readingOf(rowOf(MetricPointType.Summary, {}))).toMatchObject({
        holdsReading: true,
        count: 0,
        sum: 0,
        value: 0,
      });
    });

    test("a histogram that leaves its sum out: no value, but its count", () => {
      const row: JSONObject = rowOf(MetricPointType.Histogram, {
        count: "10",
        explicitBounds: [1],
        bucketCounts: ["4", "6"],
      });

      expect(readingOf(row)).toMatchObject({
        holdsReading: true,
        value: null,
        count: 10,
        sum: null,
      });
      expect(row["bucketCounts"]).toEqual([4, 6]);
    });
  });
});
