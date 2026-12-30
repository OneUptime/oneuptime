import { describe, expect, test } from "@jest/globals";
import { SpanStatus } from "Common/Models/AnalyticsModels/Span";
import { JSONObject } from "Common/Types/JSON";
import {
  UNKNOWN_TRACE_NAME,
  buildInsightsRequest,
  parseMetricsInsights,
  parseTracesInsights,
} from "../../FeatureSet/Dashboard/src/Utils/TelemetryInsights";

/*
 * What the Insights tabs of the Traces and the Metrics Explorer ask of a time
 * range, and how they read the answer. The counting is the server's
 * (ou-analytics-api, tests/integration/insights.rs).
 */

const CHECKOUT_ID: string = "20000000-0000-4000-8000-000000000002";
const PAYMENTS_ID: string = "30000000-0000-4000-8000-000000000003";

const RANGE: { startTime: Date; endTime: Date } = {
  startTime: new Date("2026-10-01T10:00:00.000Z"),
  endTime: new Date("2026-10-02T10:00:00.000Z"),
};

describe("buildInsightsRequest", () => {
  test("asks for the whole range of the services that are picked", () => {
    expect(
      buildInsightsRequest({
        ...RANGE,
        serviceIds: [CHECKOUT_ID, PAYMENTS_ID],
      }),
    ).toEqual({
      startTime: "2026-10-01T10:00:00.000Z",
      endTime: "2026-10-02T10:00:00.000Z",
      serviceIds: [CHECKOUT_ID, PAYMENTS_ID],
    });
  });

  test("names no services where none are picked: an empty list would keep none", () => {
    expect(buildInsightsRequest({ ...RANGE, serviceIds: [] })).toEqual({
      startTime: "2026-10-01T10:00:00.000Z",
      endTime: "2026-10-02T10:00:00.000Z",
    });
  });
});

describe("parseTracesInsights", () => {
  test("reads the services, the latencies and both lists of traces", () => {
    const failed: JSONObject = {
      traceId: "trace-1",
      name: "POST /checkout",
      serviceId: CHECKOUT_ID,
      startTime: "2026-10-01T10:05:00.000Z",
      statusCode: 2,
      durationNano: 4_000_000_000,
    };

    expect(
      parseTracesInsights({
        startTime: "2026-10-01T10:00:00.000Z",
        isWholeRange: true,
        services: [
          {
            serviceId: CHECKOUT_ID,
            requestCount: 10,
            errorCount: 4,
            p50DurationNano: 550_000_000,
            p95DurationNano: 9_050_000_000,
          },
        ],
        p50DurationNano: 1,
        p95DurationNano: 2,
        p99DurationNano: 3,
        recentErrors: [failed],
        slowest: [{ ...failed, name: "", statusCode: 0 }],
      }),
    ).toEqual({
      describedSince: null,
      services: [
        {
          serviceId: CHECKOUT_ID,
          requestCount: 10,
          errorCount: 4,
          p50DurationNano: 550_000_000,
          p95DurationNano: 9_050_000_000,
        },
      ],
      p50DurationNano: 1,
      p95DurationNano: 2,
      p99DurationNano: 3,
      recentErrors: [
        {
          traceId: "trace-1",
          name: "POST /checkout",
          isNameless: false,
          serviceId: CHECKOUT_ID,
          startTime: new Date("2026-10-01T10:05:00.000Z"),
          statusCode: SpanStatus.Error,
          durationNano: 4_000_000_000,
        },
      ],
      slowest: [
        {
          traceId: "trace-1",
          name: UNKNOWN_TRACE_NAME,
          isNameless: true,
          serviceId: CHECKOUT_ID,
          startTime: new Date("2026-10-01T10:05:00.000Z"),
          statusCode: SpanStatus.Unset,
          durationNano: 4_000_000_000,
        },
      ],
    });
  });

  test("an answer with nothing in it is a range in which nothing was sent", () => {
    expect(parseTracesInsights({})).toEqual({
      describedSince: null,
      services: [],
      p50DurationNano: 0,
      p95DurationNano: 0,
      p99DurationNano: 0,
      recentErrors: [],
      slowest: [],
    });
  });
});

describe("parseMetricsInsights", () => {
  test("reads the names of each service's metrics", () => {
    expect(
      parseMetricsInsights({
        startTime: "2026-10-01T10:00:00.000Z",
        isWholeRange: true,
        services: [
          { serviceId: CHECKOUT_ID, metricNames: ["orders.placed", "cpu"] },
          { serviceId: PAYMENTS_ID },
        ],
      }),
    ).toEqual({
      describedSince: null,
      services: [
        { serviceId: CHECKOUT_ID, metricNames: ["orders.placed", "cpu"] },
        { serviceId: PAYMENTS_ID, metricNames: [] },
      ],
    });
  });
});

describe("a range that is too large to read whole", () => {
  test("both answers say since when they describe it", () => {
    const part: { startTime: string; isWholeRange: boolean } = {
      startTime: "2026-10-02T04:00:00.000Z",
      isWholeRange: false,
    };
    const since: Date = new Date("2026-10-02T04:00:00.000Z");

    expect(parseTracesInsights(part).describedSince).toEqual(since);
    expect(parseMetricsInsights(part).describedSince).toEqual(since);
  });
});
