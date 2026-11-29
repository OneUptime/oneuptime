import {
  PromQLMetricRow,
  parsePromQLMetricRow,
  promQLSeriesFromRows,
} from "../../../../Server/Utils/PromQL/PromQLMetricRows";
import PromQLMetricSeriesSource from "../../../../Server/Utils/PromQL/PromQLMetricSeriesSource";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import PromQLEngine from "../../../../Utils/PromQL/PromQLEngine";
import {
  PromQLLabelMatcher,
  PromQLMatchType,
} from "../../../../Utils/PromQL/PromQLAst";
import {
  PromQLQueryResult,
  PromQLResultType,
  PromQLSeries,
} from "../../../../Utils/PromQL/PromQLEngineTypes";
import { formatPromQLLabels } from "../../../../Utils/PromQL/PromQLLabels";
import {
  PromQLMetricRequest,
  PromQLSeriesKind,
  PromQLStoredMetricEntry,
} from "../../../../Utils/PromQL/PromQLMetricNames";
import { describe, expect, test } from "@jest/globals";

/*
 * A STALE MARKER'S ROW ENDS THE SERIES IT WOULD HAVE FED (#11647).
 *
 * OneUptime stores a stale marker as a metric row with no value and no
 * count. PromQL read the rows and dropped it, so the series' last value
 * stood for the lookback after the series ended; a histogram's marker,
 * stored before as a point of 0 observations, read as a reset of every
 * counter it fed. Now a marker's row marks each series it would have given
 * a sample stale at its time (PromQLSeries.staleTimestampsMs) - a gauge's
 * or sum's, a histogram's buckets, count and sum, a summary's quantiles,
 * count and sum - and the engine ends them there (PromQLStaleness). Two rows
 * at one time are one, the later winning, as two samples always were.
 */

const row: (overrides: Partial<PromQLMetricRow>) => PromQLMetricRow = (
  overrides: Partial<PromQLMetricRow>,
): PromQLMetricRow => {
  return {
    name: "metric",
    metricPointType: "Gauge",
    aggregationTemporality: undefined,
    attributes: { host: "a" },
    timestampMs: 60000,
    value: 1,
    count: undefined,
    sum: undefined,
    bucketCounts: [],
    explicitBounds: [],
    summaryQuantiles: [],
    summaryValues: [],
    ...overrides,
  };
};

// A marker's row: no value, no count.
const marker: (overrides: Partial<PromQLMetricRow>) => PromQLMetricRow = (
  overrides: Partial<PromQLMetricRow>,
): PromQLMetricRow => {
  return row({ value: undefined, count: undefined, ...overrides });
};

const request: (
  storedName: string,
  kind: PromQLSeriesKind,
  seriesName: string,
) => PromQLMetricRequest = (
  storedName: string,
  kind: PromQLSeriesKind,
  seriesName: string,
): PromQLMetricRequest => {
  return { storedName, kind, seriesName };
};

interface SeriesRead {
  // [seconds, value]
  samples: Array<[number, number]>;
  // seconds
  stale: Array<number>;
}

const seriesOf: (data: {
  rows: Array<PromQLMetricRow>;
  requests: Array<PromQLMetricRequest>;
  matchers?: Array<PromQLLabelMatcher>;
  startTimeMs?: number;
  endTimeMs?: number;
}) => Record<string, SeriesRead> = (data: {
  rows: Array<PromQLMetricRow>;
  requests: Array<PromQLMetricRequest>;
  matchers?: Array<PromQLLabelMatcher>;
  startTimeMs?: number;
  endTimeMs?: number;
}): Record<string, SeriesRead> => {
  const series: Array<PromQLSeries> = promQLSeriesFromRows({
    rows: data.rows,
    requests: data.requests,
    matchers: data.matchers || [],
    startTimeMs: data.startTimeMs ?? 0,
    endTimeMs: data.endTimeMs ?? 10000000,
  });
  const result: Record<string, SeriesRead> = {};

  for (const item of series) {
    const samples: Array<[number, number]> = [];

    for (let index: number = 0; index < item.values.length; index++) {
      samples.push([item.timestampsMs[index]! / 1000, item.values[index]!]);
    }

    result[formatPromQLLabels(item.labels)] = {
      samples,
      stale: Array.from(item.staleTimestampsMs || []).map(
        (timestampMs: number): number => {
          return timestampMs / 1000;
        },
      ),
    };
  }

  return result;
};

const VALUE: Array<PromQLMetricRequest> = [
  request("xcp_pool_connected", PromQLSeriesKind.Value, "xcp_pool_connected"),
];

describe("PromQL's series from rows and stale markers", () => {
  test("a stored marker - no value, no count, as ClickHouse answers it - reads as no value and no count", () => {
    const parsed: PromQLMetricRow = parsePromQLMetricRow({
      name: "xcp_pool_connected",
      metricPointType: "Gauge",
      attributes: { pool_id: "p1" },
      timestampMs: "330000",
      value: null,
      count: null,
      sum: null,
      bucketCounts: [],
      explicitBounds: [],
      summaryQuantiles: [],
      summaryValues: [],
    });

    expect(parsed.value).toBeUndefined();
    expect(parsed.count).toBeUndefined();
  });

  test("a gauge's marker marks its series stale at its time, its samples kept", () => {
    expect(
      seriesOf({
        rows: [
          row({ name: "xcp_pool_connected", timestampMs: 300000 }),
          marker({ name: "xcp_pool_connected", timestampMs: 330000 }),
          row({ name: "xcp_pool_connected", timestampMs: 480000 }),
        ],
        requests: VALUE,
      }),
    ).toEqual({
      'xcp_pool_connected{host="a"}': {
        samples: [
          [300, 1],
          [480, 1],
        ],
        stale: [330],
      },
    });
  });

  test("a marker never becomes a sample of 0", () => {
    const read: Record<string, SeriesRead> = seriesOf({
      rows: [
        row({ name: "xcp_pool_connected", timestampMs: 300000 }),
        marker({ name: "xcp_pool_connected", timestampMs: 330000 }),
      ],
      requests: VALUE,
    });

    expect(read['xcp_pool_connected{host="a"}']!.samples).toEqual([[300, 1]]);
  });

  test("a series the window holds only markers of has nothing to read", () => {
    expect(
      seriesOf({
        rows: [marker({ name: "xcp_pool_connected", timestampMs: 330000 })],
        requests: VALUE,
      }),
    ).toEqual({});
  });

  test("a marker after a sample at its own time wins, as the later row does", () => {
    expect(
      seriesOf({
        rows: [
          row({ name: "xcp_pool_connected", timestampMs: 240000 }),
          row({ name: "xcp_pool_connected", timestampMs: 300000 }),
          marker({ name: "xcp_pool_connected", timestampMs: 300000 }),
        ],
        requests: VALUE,
      }),
    ).toEqual({
      'xcp_pool_connected{host="a"}': { samples: [[240, 1]], stale: [300] },
    });
  });

  test("a sample after a marker at its own time wins: the series did not end", () => {
    expect(
      seriesOf({
        rows: [
          marker({ name: "xcp_pool_connected", timestampMs: 300000 }),
          row({ name: "xcp_pool_connected", timestampMs: 300000, value: 0 }),
        ],
        requests: VALUE,
      }),
    ).toEqual({
      'xcp_pool_connected{host="a"}': { samples: [[300, 0]], stale: [] },
    });
  });

  test("two markers at one time are one", () => {
    expect(
      seriesOf({
        rows: [
          row({ name: "xcp_pool_connected", timestampMs: 240000 }),
          marker({ name: "xcp_pool_connected", timestampMs: 300000 }),
          marker({ name: "xcp_pool_connected", timestampMs: 300000 }),
        ],
        requests: VALUE,
      })['xcp_pool_connected{host="a"}']!.stale,
    ).toEqual([300]);
  });

  test("a marker outside the window is left out, as a sample is", () => {
    expect(
      seriesOf({
        rows: [
          row({ name: "xcp_pool_connected", timestampMs: 300000 }),
          marker({ name: "xcp_pool_connected", timestampMs: 900000 }),
        ],
        requests: VALUE,
        endTimeMs: 600000,
      })['xcp_pool_connected{host="a"}']!.stale,
    ).toEqual([]);
  });

  test("a marker of a series the matchers drop marks nothing", () => {
    const matchers: Array<PromQLLabelMatcher> = [
      { name: "host", type: PromQLMatchType.Equal, value: "b" },
    ];

    expect(
      seriesOf({
        rows: [
          row({ name: "xcp_pool_connected", timestampMs: 300000 }),
          marker({ name: "xcp_pool_connected", timestampMs: 330000 }),
        ],
        requests: VALUE,
        matchers,
      }),
    ).toEqual({});
  });

  test("a delta counter's total is left as it was across a marker, for the samples after it to add to", () => {
    const requests: Array<PromQLMetricRequest> = [
      request("requests", PromQLSeriesKind.Value, "requests_total"),
    ];
    const delta: Partial<PromQLMetricRow> = {
      name: "requests",
      metricPointType: "Sum",
      aggregationTemporality: "Delta",
    };

    expect(
      seriesOf({
        rows: [
          row({ ...delta, timestampMs: 60000, value: 5 }),
          row({ ...delta, timestampMs: 120000, value: 5 }),
          marker({ ...delta, timestampMs: 150000 }),
          row({ ...delta, timestampMs: 240000, value: 5 }),
        ],
        requests,
      }),
    ).toEqual({
      'requests_total{host="a"}': {
        samples: [
          [60, 5],
          [120, 10],
          [240, 15],
        ],
        stale: [150],
      },
    });
  });

  test("a histogram's marker ends each of its buckets, its count and its sum - never a reset to 0", () => {
    const histogram: Partial<PromQLMetricRow> = {
      name: "http.server.duration",
      metricPointType: "Histogram",
      attributes: { route: "/" },
      explicitBounds: [0.1, 1],
    };
    const requests: Array<PromQLMetricRequest> = [
      request(
        "http.server.duration",
        PromQLSeriesKind.Bucket,
        "http_server_duration_bucket",
      ),
      request(
        "http.server.duration",
        PromQLSeriesKind.Count,
        "http_server_duration_count",
      ),
      request(
        "http.server.duration",
        PromQLSeriesKind.Sum,
        "http_server_duration_sum",
      ),
    ];

    const read: Record<string, SeriesRead> = seriesOf({
      rows: [
        row({
          ...histogram,
          timestampMs: 300000,
          value: 12,
          count: 10,
          sum: 12,
          bucketCounts: [4, 5, 1],
        }),
        // As ingest stores one now: its bounds kept, no counts at all.
        marker({ ...histogram, timestampMs: 330000 }),
      ],
      requests,
    });

    expect(read).toEqual({
      'http_server_duration_bucket{le="0.1", route="/"}': {
        samples: [[300, 4]],
        stale: [330],
      },
      'http_server_duration_bucket{le="1", route="/"}': {
        samples: [[300, 9]],
        stale: [330],
      },
      'http_server_duration_bucket{le="+Inf", route="/"}': {
        samples: [[300, 10]],
        stale: [330],
      },
      'http_server_duration_count{route="/"}': {
        samples: [[300, 10]],
        stale: [330],
      },
      'http_server_duration_sum{route="/"}': {
        samples: [[300, 12]],
        stale: [330],
      },
    });
  });

  test("a summary's marker ends each quantile it names, its count and its sum", () => {
    const summary: Partial<PromQLMetricRow> = {
      name: "rpc.duration",
      metricPointType: "Summary",
      attributes: {},
      summaryQuantiles: [0.5, 0.99],
    };
    const requests: Array<PromQLMetricRequest> = [
      request("rpc.duration", PromQLSeriesKind.Value, "rpc_duration"),
      request("rpc.duration", PromQLSeriesKind.Count, "rpc_duration_count"),
      request("rpc.duration", PromQLSeriesKind.Sum, "rpc_duration_sum"),
    ];

    const read: Record<string, SeriesRead> = seriesOf({
      rows: [
        row({
          ...summary,
          timestampMs: 300000,
          value: 30,
          count: 3,
          sum: 30,
          summaryValues: [9, 20],
        }),
        marker({ ...summary, timestampMs: 330000, summaryValues: [] }),
      ],
      requests,
    });

    expect(read['rpc_duration{quantile="0.5"}']!.stale).toEqual([330]);
    expect(read['rpc_duration{quantile="0.99"}']!.stale).toEqual([330]);
    expect(read["rpc_duration_count"]!.stale).toEqual([330]);
    expect(read["rpc_duration_sum"]!.stale).toEqual([330]);
    expect(read['rpc_duration{quantile="0.5"}']!.samples).toEqual([[300, 9]]);
  });

  test("a histogram that sends no sum is no marker: its count is read", () => {
    const read: Record<string, SeriesRead> = seriesOf({
      rows: [
        row({
          name: "queue.wait",
          metricPointType: "Histogram",
          attributes: {},
          value: undefined,
          sum: undefined,
          count: 7,
          explicitBounds: [1],
          bucketCounts: [7, 0],
          timestampMs: 300000,
        }),
      ],
      requests: [
        request("queue.wait", PromQLSeriesKind.Count, "queue_wait_count"),
      ],
    });

    expect(read).toEqual({
      queue_wait_count: { samples: [[300, 7]], stale: [] },
    });
  });
});

describe("a PromQL query over stored rows that hold a marker", () => {
  const PROJECT_ID: ObjectID = ObjectID.generate();

  const stored: (data: {
    name: string;
    atSeconds: number;
    value: number | null;
  }) => JSONObject = (data: {
    name: string;
    atSeconds: number;
    value: number | null;
  }): JSONObject => {
    return {
      name: data.name,
      metricPointType: "Gauge",
      aggregationTemporality: "",
      attributes: { "resource.xcp_ng.pool.id": "p1" },
      timestampMs: String(data.atSeconds * 1000),
      value: data.value,
      count: null,
      sum: null,
      bucketCounts: [],
      explicitBounds: [],
      summaryQuantiles: [],
      summaryValues: [],
    };
  };

  const engineOver: (rows: Array<JSONObject>) => PromQLEngine = (
    rows: Array<JSONObject>,
  ): PromQLEngine => {
    return new PromQLEngine(
      new PromQLMetricSeriesSource({
        projectId: PROJECT_ID,
        serviceFilter: {},
        listStoredNames: async (): Promise<Array<PromQLStoredMetricEntry>> => {
          return ["xcp_pool_connected"];
        },
        readRows: async (_statement: Statement): Promise<Array<JSONObject>> => {
          return rows;
        },
      }),
    );
  };

  const ROWS: Array<JSONObject> = [
    stored({ name: "xcp_pool_connected", atSeconds: 240, value: 1 }),
    stored({ name: "xcp_pool_connected", atSeconds: 300, value: 1 }),
    // The probe's failed read: a stale marker.
    stored({ name: "xcp_pool_connected", atSeconds: 330, value: null }),
  ];

  test("an instant query after the marker finds the pool gone, though its last sample is 30 s old", async () => {
    const result: PromQLQueryResult = await engineOver(ROWS).instantQuery(
      "xcp_pool_connected",
      360 * 1000,
    );

    expect(result).toEqual({
      resultType: PromQLResultType.Vector,
      samples: [],
    });
  });

  test("before the marker it reads the pool connected", async () => {
    const result: PromQLQueryResult = await engineOver(ROWS).instantQuery(
      "xcp_pool_connected",
      320 * 1000,
    );

    expect(result.resultType).toBe(PromQLResultType.Vector);
    expect(
      result.resultType === PromQLResultType.Vector
        ? result.samples.map((sample: { value: number }): number => {
            return sample.value;
          })
        : [],
    ).toEqual([1]);
  });

  test("absent() fires on the marker, as a Prometheus alert on a lost pool does", async () => {
    const result: PromQLQueryResult = await engineOver(ROWS).instantQuery(
      "absent(xcp_pool_connected)",
      360 * 1000,
    );

    expect(result.resultType).toBe(PromQLResultType.Vector);
    expect(
      result.resultType === PromQLResultType.Vector
        ? result.samples.length
        : 0,
    ).toBe(1);
  });
});
