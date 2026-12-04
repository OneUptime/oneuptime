import {
  PromQLMetricRow,
  parsePromQLMetricRow,
  parsePromQLMetricRows,
  promQLSeriesFromRows,
} from "../../../../Server/Utils/PromQL/PromQLMetricRows";
import PromQLMetricSeriesSource, {
  buildPromQLMetricRowsStatement,
  buildPromQLMutableMetricRowsStatement,
} from "../../../../Server/Utils/PromQL/PromQLMetricSeriesSource";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import {
  PromQLLabelMatcher,
  PromQLMatchType,
} from "../../../../Utils/PromQL/PromQLAst";
import { PromQLSeries } from "../../../../Utils/PromQL/PromQLEngineTypes";
import PromQLError from "../../../../Utils/PromQL/PromQLError";
import PromQLLabelOrigins from "../../../../Utils/PromQL/PromQLLabelOrigins";
import * as PromQLLabels from "../../../../Utils/PromQL/PromQLLabels";
import * as PromQLMetricNames from "../../../../Utils/PromQL/PromQLMetricNames";
import {
  PromQLMetricRequest,
  PromQLSeriesKind,
  PromQLStoredMetricEntry,
} from "../../../../Utils/PromQL/PromQLMetricNames";
import { describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * A SERIES' POINTS READ AS ONE ROW, AND ITS LABELS MADE ONCE (#12691).
 *
 * The metric table's read answered a row per point, each with its series'
 * whole attributes map, and every row's labels were made again: a 3-hour
 * range query over 768 request counters made the same labels 740 times
 * each, from a 329 MB answer - 587 MB, past the longest string V8 holds,
 * when each series had sixteen attributes. The read now groups a series'
 * points into one row (buildPromQLMetricRowsStatement), its points read
 * back sharing one attributes object (parsePromQLMetricRows), and
 * promQLSeriesFromRows makes each attributes object's labels once.
 *
 * What a query answers must not change: the same points, the same series
 * in the same order, the same samples, delta totals, stale markers and
 * label origins.
 */

const MINUTE: number = 60_000;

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

// A series' points as the grouped read answers them, from its points' rows.
const seriesRowOf: (points: Array<JSONObject>) => JSONObject = (
  points: Array<JSONObject>,
): JSONObject => {
  const first: JSONObject = points[0]!;
  const column: (name: string) => Array<unknown> = (
    name: string,
  ): Array<unknown> => {
    return points.map((point: JSONObject): unknown => {
      return point[name] === undefined ? null : point[name];
    });
  };
  // A list column is sent only when one of the points has a list in it.
  const listColumn: (name: string) => Array<unknown> = (
    name: string,
  ): Array<unknown> => {
    const lists: Array<unknown> = points.map((point: JSONObject): unknown => {
      return point[name] || [];
    });

    return lists.some((list: unknown): boolean => {
      return (list as Array<unknown>).length > 0;
    })
      ? lists
      : [];
  };

  return {
    name: first["name"],
    metricPointType: first["metricPointType"] ?? null,
    aggregationTemporality: first["aggregationTemporality"] ?? null,
    attributes: first["attributes"],
    timestampsMs: column("timestampMs"),
    values: column("value"),
    counts: column("count"),
    sums: column("sum"),
    bucketCounts: listColumn("bucketCounts"),
    explicitBounds: listColumn("explicitBounds"),
    summaryQuantiles: listColumn("summaryQuantiles"),
    summaryValues: listColumn("summaryValues"),
  } as JSONObject;
};

// The points of every series row, each with its own copy of the attributes.
const pointsWithTheirOwnAttributes: (
  seriesRows: Array<JSONObject>,
) => Array<PromQLMetricRow> = (
  seriesRows: Array<JSONObject>,
): Array<PromQLMetricRow> => {
  return seriesRows.flatMap((seriesRow: JSONObject): Array<PromQLMetricRow> => {
    return parsePromQLMetricRows(seriesRow).map(
      (point: PromQLMetricRow): PromQLMetricRow => {
        return {
          ...point,
          attributes: JSON.parse(JSON.stringify(point.attributes)) as Record<
            string,
            unknown
          >,
        };
      },
    );
  });
};

const histogramPoint: (
  attributes: JSONObject,
  minute: number,
  bucketCounts: Array<number>,
) => JSONObject = (
  attributes: JSONObject,
  minute: number,
  bucketCounts: Array<number>,
): JSONObject => {
  return {
    name: "http.server.duration",
    metricPointType: "Histogram",
    aggregationTemporality: "Cumulative",
    attributes,
    timestampMs: String(minute * MINUTE),
    count: String(
      bucketCounts.reduce((total: number, count: number): number => {
        return total + count;
      }, 0),
    ),
    sum: 1.5 * minute,
    bucketCounts: bucketCounts.map((count: number): string => {
      return String(count);
    }),
    explicitBounds: [0.1, 0.5],
  };
};

const gaugePoint: (
  name: string,
  attributes: JSONObject,
  minute: number,
  value: number | null,
  extra?: JSONObject,
) => JSONObject = (
  name: string,
  attributes: JSONObject,
  minute: number,
  value: number | null,
  extra: JSONObject = {},
): JSONObject => {
  return {
    name,
    metricPointType: "Gauge",
    attributes,
    timestampMs: String(minute * MINUTE),
    value,
    ...extra,
  };
};

/*
 * Every shape a read holds, a row per series: histograms (one whose counts
 * stop short of +Inf), a delta sum, a summary, a gauge with a stale marker,
 * a classic histogram stored as sums with `le`, and attribute maps that
 * make one label set (`a.b` and `a_b`, an empty value) taking turns.
 */
const MIXED_SERIES_ROWS: Array<JSONObject> = [
  seriesRowOf(
    [1, 2, 3, 4].map((minute: number): JSONObject => {
      return histogramPoint({ "http.route": "/a" }, minute, [
        minute,
        2 * minute,
        minute,
      ]);
    }),
  ),
  seriesRowOf(
    [1, 2, 3, 4].map((minute: number): JSONObject => {
      return histogramPoint({ "http.route": "/b" }, minute, [minute, minute]);
    }),
  ),
  seriesRowOf(
    [1, 2, 3, 4, 5].map((minute: number): JSONObject => {
      return {
        name: "queue.processed",
        metricPointType: "Sum",
        aggregationTemporality: "Delta",
        attributes: { queue: "orders" },
        timestampMs: String(minute * MINUTE),
        value: minute % 3,
      };
    }),
  ),
  seriesRowOf(
    [1, 2, 3].map((minute: number): JSONObject => {
      return {
        name: "rpc.duration",
        metricPointType: "Summary",
        attributes: { "rpc.method": "get" },
        timestampMs: String(minute * MINUTE),
        count: String(minute),
        sum: 12 * minute,
        summaryQuantiles: [0.5, 0.99],
        summaryValues: [10 + minute, 50 + minute],
      };
    }),
  ),
  seriesRowOf([
    gaugePoint("memory", { host: "h1" }, 1, 5),
    gaugePoint("memory", { host: "h1" }, 2, null),
    gaugePoint("memory", { host: "h1" }, 3, 7),
  ]),
  ...["0.1", "+Inf"].map((le: string): JSONObject => {
    return seriesRowOf(
      [1, 2, 3].map((minute: number): JSONObject => {
        return {
          name: "legacy_bucket",
          metricPointType: "Sum",
          aggregationTemporality: "Cumulative",
          attributes: { job: "x", le },
          timestampMs: String(minute * MINUTE),
          value: le === "+Inf" ? 2 * minute : minute,
        };
      }),
    );
  }),
  seriesRowOf(
    [1, 3, 5].map((minute: number): JSONObject => {
      return gaugePoint("weird", { "a.b": "1", c: "" }, minute, minute);
    }),
  ),
  seriesRowOf(
    [2, 4, 6].map((minute: number): JSONObject => {
      return gaugePoint("weird", { a_b: "1" }, minute, minute * 10);
    }),
  ),
];

const MIXED_REQUESTS: Array<PromQLMetricRequest> = [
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
  request("queue.processed", PromQLSeriesKind.Value, "queue_processed_total"),
  request("rpc.duration", PromQLSeriesKind.Value, "rpc_duration"),
  request("rpc.duration", PromQLSeriesKind.Count, "rpc_duration_count"),
  request("memory", PromQLSeriesKind.Value, "memory"),
  request("legacy_bucket", PromQLSeriesKind.Value, "legacy_bucket"),
  request("weird", PromQLSeriesKind.Value, "weird"),
];

describe("a series' points, read back from its row (parsePromQLMetricRows)", () => {
  const points: Array<JSONObject> = [
    {
      name: "http.server.duration",
      metricPointType: "Histogram",
      aggregationTemporality: "Delta",
      attributes: { "http.route": "/a", ["__proto__"]: "p" },
      timestampMs: "60000",
      value: null,
      count: "3",
      sum: 0.5,
      bucketCounts: ["1", "2"],
      explicitBounds: [0.5],
    },
    {
      name: "http.server.duration",
      metricPointType: "Histogram",
      aggregationTemporality: "Delta",
      attributes: { "http.route": "/a", ["__proto__"]: "p" },
      timestampMs: "120000",
      value: 1.5,
      count: "4",
      sum: null,
      bucketCounts: ["2", "2"],
      explicitBounds: [0.5],
    },
    // A stale marker: no value, no count, no lists.
    {
      name: "http.server.duration",
      metricPointType: "Histogram",
      aggregationTemporality: "Delta",
      attributes: { "http.route": "/a", ["__proto__"]: "p" },
      timestampMs: "180000",
      value: null,
      count: null,
      sum: null,
    },
  ];
  // As ClickHouse answers JSON: an attribute named __proto__ is a key of its own.
  const seriesRow: JSONObject = JSON.parse(
    JSON.stringify(seriesRowOf(points)),
  ) as JSONObject;

  test("each point is what parsePromQLMetricRow reads for its own row", () => {
    expect(parsePromQLMetricRows(seriesRow)).toEqual(
      points.map((point: JSONObject): PromQLMetricRow => {
        return parsePromQLMetricRow(JSON.parse(JSON.stringify(point)));
      }),
    );
  });

  test("every point shares the series' one attributes object, its own keys and all", () => {
    const read: Array<PromQLMetricRow> = parsePromQLMetricRows(seriesRow);

    expect(read).toHaveLength(3);

    for (const point of read) {
      expect(point.attributes).toBe(read[0]!.attributes);
    }

    expect(Object.keys(read[0]!.attributes)).toEqual([
      "http.route",
      "__proto__",
    ]);
  });

  test("ClickHouse 26.7's numbers and 24.8's quoted 64-bit integers read the same", () => {
    const unquoted: JSONObject = {
      ...seriesRow,
      timestampsMs: [60000, 120000, 180000],
      counts: [3, 4, null],
      bucketCounts: [[1, 2], [2, 2], []],
    };

    expect(parsePromQLMetricRows(unquoted)).toEqual(
      parsePromQLMetricRows(seriesRow),
    );
  });

  test("a series none of whose points has a list sends none, and each point reads none", () => {
    const gauge: JSONObject = seriesRowOf([
      gaugePoint("memory", { host: "h1" }, 1, 5),
      gaugePoint("memory", { host: "h1" }, 2, 6),
    ]);

    expect(gauge["bucketCounts"]).toEqual([]);

    for (const point of parsePromQLMetricRows(gauge)) {
      expect(point.bucketCounts).toEqual([]);
      expect(point.explicitBounds).toEqual([]);
      expect(point.summaryQuantiles).toEqual([]);
      expect(point.summaryValues).toEqual([]);
    }
  });

  test("a point's row is one point, as parsePromQLMetricRow reads it", () => {
    expect(parsePromQLMetricRows(points[0]!)).toEqual([
      parsePromQLMetricRow(points[0]!),
    ]);
  });

  test("a series with attributes that are no map reads none, still shared", () => {
    const read: Array<PromQLMetricRow> = parsePromQLMetricRows({
      ...seriesRow,
      attributes: ["not", "a", "map"],
    });

    expect(read[0]!.attributes).toEqual({});
    expect(read[2]!.attributes).toBe(read[0]!.attributes);
  });

  test("a series row with no points is none", () => {
    expect(parsePromQLMetricRows({ ...seriesRow, timestampsMs: [] })).toEqual(
      [],
    );
  });
});

describe("the series rows make, whether a series' points share their attributes or not", () => {
  const shared: Array<PromQLMetricRow> = MIXED_SERIES_ROWS.flatMap(
    (seriesRow: JSONObject): Array<PromQLMetricRow> => {
      return parsePromQLMetricRows(seriesRow);
    },
  );
  const own: Array<PromQLMetricRow> =
    pointsWithTheirOwnAttributes(MIXED_SERIES_ROWS);

  test("the same series, in the same order, with the same samples, totals and stale markers", () => {
    const fromShared: Array<PromQLSeries> = promQLSeriesFromRows({
      rows: shared,
      requests: MIXED_REQUESTS,
      matchers: [],
      startTimeMs: 0,
      endTimeMs: 10 * MINUTE,
    });

    expect(fromShared).toEqual(
      promQLSeriesFromRows({
        rows: own,
        requests: MIXED_REQUESTS,
        matchers: [],
        startTimeMs: 0,
        endTimeMs: 10 * MINUTE,
      }),
    );

    /*
     * Every shape made its series: each histogram's three buckets, count
     * and sum; the delta total; the summary's two quantiles and count; the
     * gauge; the two classic buckets; and one series of the two maps.
     */
    expect(fromShared.length).toBe(18);
  });

  test("with matchers, and a window that starts after the first points", () => {
    const matchers: Array<PromQLLabelMatcher> = [
      { name: "http_route", type: PromQLMatchType.NotEqual, value: "/b" },
      { name: "le", type: PromQLMatchType.RegexNoMatch, value: "0\\.5" },
    ];

    expect(
      promQLSeriesFromRows({
        rows: shared,
        requests: MIXED_REQUESTS,
        matchers,
        startTimeMs: 2 * MINUTE,
        endTimeMs: 10 * MINUTE,
      }),
    ).toEqual(
      promQLSeriesFromRows({
        rows: own,
        requests: MIXED_REQUESTS,
        matchers,
        startTimeMs: 2 * MINUTE,
        endTimeMs: 10 * MINUTE,
      }),
    );
  });

  test("the same label origins are recorded", () => {
    const fromShared: PromQLLabelOrigins = new PromQLLabelOrigins();
    const fromOwn: PromQLLabelOrigins = new PromQLLabelOrigins();
    const series: Array<PromQLSeries> = promQLSeriesFromRows({
      rows: shared,
      requests: MIXED_REQUESTS,
      matchers: [],
      startTimeMs: 0,
      endTimeMs: 10 * MINUTE,
      labelOrigins: fromShared,
    });

    promQLSeriesFromRows({
      rows: own,
      requests: MIXED_REQUESTS,
      matchers: [],
      startTimeMs: 0,
      endTimeMs: 10 * MINUTE,
      labelOrigins: fromOwn,
    });

    for (const item of series) {
      expect(fromShared.attributesOf(item.labels)).toEqual(
        fromOwn.attributesOf(item.labels),
      );
    }

    // `a.b` and `a_b` both made a_b="1": no one key is its origin.
    expect(fromShared.originOf("a_b", "1")).toBeNull();
    expect(fromShared.originOf("http_route", "/a")).toEqual([
      { key: "http.route", value: "/a" },
    ]);
  });
});

describe("a series' labels are made once, however many points it has (#12691)", () => {
  // 24 request counters, a point every 15 seconds for `minutes`.
  const counters: (minutes: number) => Array<PromQLMetricRow> = (
    minutes: number,
  ): Array<PromQLMetricRow> => {
    const rows: Array<JSONObject> = [];

    for (let series: number = 0; series < 24; series++) {
      const points: Array<JSONObject> = [];

      for (let index: number = 0; index < minutes * 4; index++) {
        points.push({
          name: "http.server.request.count",
          metricPointType: "Sum",
          aggregationTemporality: "Cumulative",
          attributes: {
            "resource.service.name": `service-${series % 8}`,
            "http.route": `/route-${series % 3}`,
            "http.response.status_code": "200",
          },
          timestampMs: String(index * 15000 + series),
          value: index * (series + 1),
        });
      }

      rows.push(seriesRowOf(points));
    }

    return rows.flatMap((seriesRow: JSONObject): Array<PromQLMetricRow> => {
      return parsePromQLMetricRows(seriesRow);
    });
  };

  const countWork: (rows: Array<PromQLMetricRow>) => {
    labels: number;
    keys: number;
    series: number;
  } = (
    rows: Array<PromQLMetricRow>,
  ): { labels: number; keys: number; series: number } => {
    const labels: SpyInstance<
      typeof PromQLMetricNames.attributesToPromQLLabels
    > = jest.spyOn(PromQLMetricNames, "attributesToPromQLLabels");
    const keys: SpyInstance<typeof PromQLLabels.promQLLabelsKey> = jest.spyOn(
      PromQLLabels,
      "promQLLabelsKey",
    );

    try {
      const series: Array<PromQLSeries> = promQLSeriesFromRows({
        rows,
        requests: [
          request(
            "http.server.request.count",
            PromQLSeriesKind.Value,
            "http_server_request_count_total",
          ),
        ],
        matchers: [],
        startTimeMs: -1,
        endTimeMs: 4 * 60 * MINUTE,
      });

      return {
        labels: labels.mock.calls.length,
        keys: keys.mock.calls.length,
        series: series.length,
      };
    } finally {
      labels.mockRestore();
      keys.mockRestore();
    }
  };

  test("a point a series, or three hours of them: the same labels and keys made", () => {
    const one: { labels: number; keys: number; series: number } = countWork(
      counters(0.25),
    );
    const threeHours: { labels: number; keys: number; series: number } =
      countWork(counters(180));

    expect(one.series).toBe(24);
    expect(threeHours.series).toBe(24);
    // Once a series' attributes, not once a point: 24, not 17,280.
    expect(threeHours.labels).toBe(24);
    expect(threeHours.keys).toBe(one.keys);
  });

  test("points that each carry their own attributes object still make their labels each", () => {
    const rows: Array<PromQLMetricRow> = counters(1);
    const own: Array<PromQLMetricRow> = rows.map(
      (row: PromQLMetricRow): PromQLMetricRow => {
        return { ...row, attributes: { ...row.attributes } };
      },
    );

    expect(countWork(own).labels).toBe(rows.length);
    expect(countWork(own).series).toBe(24);
  });
});

describe("rows are read oldest first, as a stable sort by time leaves them", () => {
  const values: (
    rows: Array<PromQLMetricRow>,
    name?: string,
  ) => Array<Array<[number, number]>> = (
    rows: Array<PromQLMetricRow>,
    name: string = "weird",
  ): Array<Array<[number, number]>> => {
    return promQLSeriesFromRows({
      rows,
      requests: [request(name, PromQLSeriesKind.Value, name)],
      matchers: [],
      startTimeMs: -Infinity,
      endTimeMs: Infinity,
    }).map((series: PromQLSeries): Array<[number, number]> => {
      return Array.from(series.timestampsMs).map(
        (timestampMs: number, index: number): [number, number] => {
          return [timestampMs, series.values[index]!];
        },
      );
    });
  };

  const gauge: (
    attributes: Record<string, unknown>,
    timestampMs: number,
    value: number,
  ) => PromQLMetricRow = (
    attributes: Record<string, unknown>,
    timestampMs: number,
    value: number,
  ): PromQLMetricRow => {
    return parsePromQLMetricRows(
      gaugePoint("weird", attributes as JSONObject, 0, value, {
        timestampMs,
      }),
    )[0]!;
  };

  test("two attribute maps that make one series, read a series at a time, interleave by time", () => {
    const dotted: Record<string, unknown> = { "a.b": "1" };
    const underscored: Record<string, unknown> = { a_b: "1" };

    expect(
      values([
        gauge(dotted, 1000, 1),
        gauge(dotted, 3000, 3),
        gauge(underscored, 2000, 2),
        gauge(underscored, 4000, 4),
      ]),
    ).toEqual([
      [
        [1000, 1],
        [2000, 2],
        [3000, 3],
        [4000, 4],
      ],
    ]);
  });

  test("a delta series' total adds up in time order across its attribute maps", () => {
    const delta: (
      attributes: Record<string, unknown>,
      timestampMs: number,
      value: number,
    ) => PromQLMetricRow = (
      attributes: Record<string, unknown>,
      timestampMs: number,
      value: number,
    ): PromQLMetricRow => {
      return {
        ...gauge(attributes, timestampMs, value),
        metricPointType: "Sum",
        aggregationTemporality: "Delta",
      };
    };
    const dotted: Record<string, unknown> = { "a.b": "1" };
    const underscored: Record<string, unknown> = { a_b: "1" };

    expect(
      values([
        delta(dotted, 1000, 1),
        delta(dotted, 3000, 100),
        delta(underscored, 2000, 10),
      ]),
    ).toEqual([
      [
        [1000, 1],
        [2000, 11],
        [3000, 111],
      ],
    ]);
  });

  test("two rows at one time: the later one in the read wins", () => {
    const dotted: Record<string, unknown> = { "a.b": "1" };
    const underscored: Record<string, unknown> = { a_b: "1" };

    expect(
      values([gauge(dotted, 1000, 1), gauge(underscored, 1000, 2)]),
    ).toEqual([[[1000, 2]]]);
    expect(
      values([gauge(underscored, 1000, 2), gauge(dotted, 1000, 1)]),
    ).toEqual([[[1000, 1]]]);
  });

  test("series are listed in the order their first rows came, not the order they were read", () => {
    const series: Array<PromQLSeries> = promQLSeriesFromRows({
      rows: [
        gauge({ host: "late" }, 3000, 1),
        gauge({ host: "late" }, 4000, 1),
        gauge({ host: "early" }, 1000, 1),
        gauge({ host: "tie-first" }, 2000, 1),
        gauge({ host: "tie-second" }, 2000, 1),
      ],
      requests: [request("weird", PromQLSeriesKind.Value, "weird")],
      matchers: [],
      startTimeMs: 0,
      endTimeMs: 10000,
    });

    expect(
      series.map((item: PromQLSeries): string | undefined => {
        return item.labels["host"];
      }),
    ).toEqual(["early", "tie-first", "tie-second", "late"]);
  });

  test("times that are no whole number are ordered as they always were", () => {
    const host: Record<string, unknown> = { host: "a" };

    expect(
      values([gauge(host, 2.5, 3), gauge(host, 0.5, 1), gauge(host, 1.5, 2)]),
    ).toEqual([
      [
        [0.5, 1],
        [1.5, 2],
        [2.5, 3],
      ],
    ]);
  });

  test("times too far apart to key exactly are ordered as they always were", () => {
    const host: Record<string, unknown> = { host: "a" };
    // (span + 1) x rows is past 2^53: the keys would not be exact.
    const far: number = Number.MAX_SAFE_INTEGER - 1;

    expect(
      values([gauge(host, far, 3), gauge(host, 0, 1), gauge(host, far, 4)]),
    ).toEqual([
      [
        [0, 1],
        [far, 4],
      ],
    ]);
  });
});

describe("the metric table's read, a row per series", () => {
  const PROJECT_ID: ObjectID = new ObjectID(
    "0c126910-0000-4000-8000-000000000001",
  );
  const statement: Statement = buildPromQLMetricRowsStatement({
    projectId: PROJECT_ID,
    storedNames: ["http.server.request.count"],
    startTimeMs: 0,
    endTimeMs: 60 * MINUTE,
    serviceFilter: {},
    matchers: [],
    limit: 1000001,
  });

  test("groups the window's points by series, after the limit on points", () => {
    const query: string = statement.query;

    expect(query).toContain(
      "groupArray((timestampMs, value, count, sum, bucketCounts, explicitBounds, summaryQuantiles, summaryValues))",
    );
    expect(query).toContain(
      "GROUP BY name, metricPointType, aggregationTemporality, attributes",
    );
    // Oldest first within a series.
    expect(query).toContain("arraySort(p -> p.1, groupArray(");
    // The limit is on the points read, inside the grouping.
    expect(query.indexOf("LIMIT {p")).toBeGreaterThan(-1);
    expect(query.indexOf("LIMIT {p")).toBeLessThan(query.indexOf("GROUP BY"));
    // Each series' attributes once, its points' columns as lists.
    expect(query).toMatch(
      /^SELECT name, metricPointType, aggregationTemporality, attributes, arrayMap\(p -> p\.1, points\) AS timestampsMs, /,
    );
    expect(query).toContain(
      "if(arrayExists(p -> notEmpty(p.5), points), arrayMap(p -> p.5, points), []) AS bucketCounts",
    );
    expect(query).toContain("max_execution_time = 30");
  });

  test("the mutable metrics' read is still a row per point", () => {
    const mutable: Statement = buildPromQLMutableMetricRowsStatement({
      projectId: PROJECT_ID,
      storedNames: ["oneuptime.incident.count"],
      startTimeMs: 0,
      endTimeMs: MINUTE,
      serviceFilter: {},
      matchers: [],
      limit: 10,
    });

    expect(mutable.query).not.toContain("groupArray((timestampMs");
    expect(mutable.query).toContain(") AS timestampMs, latestValue AS value");
  });

  // A source whose metric table answers these series rows.
  const sourceAnswering: (
    seriesRows: Array<JSONObject>,
    maxRows?: number,
  ) => PromQLMetricSeriesSource = (
    seriesRows: Array<JSONObject>,
    maxRows?: number,
  ): PromQLMetricSeriesSource => {
    return new PromQLMetricSeriesSource({
      projectId: PROJECT_ID,
      serviceFilter: {},
      maxRows,
      listStoredNames: async (): Promise<Array<PromQLStoredMetricEntry>> => {
        return [{ name: "http.server.duration", unit: "s" }];
      },
      readRows: async (): Promise<Array<JSONObject>> => {
        return seriesRows;
      },
    });
  };

  const HISTOGRAMS: Array<JSONObject> = MIXED_SERIES_ROWS.slice(0, 2);

  test("a series row's points become the series its points' rows did", async () => {
    const pointRows: Array<JSONObject> = HISTOGRAMS.flatMap(
      (seriesRow: JSONObject): Array<JSONObject> => {
        return parsePromQLMetricRows(seriesRow).map(
          (point: PromQLMetricRow): JSONObject => {
            return { ...point } as unknown as JSONObject;
          },
        );
      },
    );
    const selection: Parameters<PromQLMetricSeriesSource["select"]>[0] = {
      metricName: "http_server_duration_seconds_bucket",
      matchers: [
        {
          name: "__name__",
          type: PromQLMatchType.Equal,
          value: "http_server_duration_seconds_bucket",
        },
      ],
      startTimeMs: 0,
      endTimeMs: 10 * MINUTE,
    };

    const fromSeries: Array<PromQLSeries> =
      await sourceAnswering(HISTOGRAMS).select(selection);

    expect(fromSeries).toHaveLength(6);
    expect(fromSeries).toEqual(
      await sourceAnswering(pointRows).select(selection),
    );
  });

  test("the row limit counts points, not series", async () => {
    const selection: Parameters<PromQLMetricSeriesSource["select"]>[0] = {
      metricName: "http_server_duration_seconds_count",
      matchers: [
        {
          name: "__name__",
          type: PromQLMatchType.Equal,
          value: "http_server_duration_seconds_count",
        },
      ],
      startTimeMs: 0,
      endTimeMs: 10 * MINUTE,
    };

    // Two series of four points: eight points.
    await expect(
      sourceAnswering(HISTOGRAMS, 7).select(selection),
    ).rejects.toThrow(PromQLError);
    await expect(
      sourceAnswering(HISTOGRAMS, 8).select(selection),
    ).resolves.toHaveLength(2);
  });
});
