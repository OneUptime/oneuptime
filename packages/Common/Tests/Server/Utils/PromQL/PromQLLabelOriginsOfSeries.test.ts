import PromQLMetricSeriesSource from "../../../../Server/Utils/PromQL/PromQLMetricSeriesSource";
import {
  PromQLMetricRow,
  parsePromQLMetricRow,
  promQLSeriesFromRows,
} from "../../../../Server/Utils/PromQL/PromQLMetricRows";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import { SeriesLabelAttributes } from "../../../../Types/Monitor/MetricMonitor/MetricSeriesResult";
import PromQLEngine from "../../../../Utils/PromQL/PromQLEngine";
import {
  PromQLMatrixResultSeries,
  PromQLQueryResult,
  PromQLResultType,
} from "../../../../Utils/PromQL/PromQLEngineTypes";
import PromQLLabelOrigins from "../../../../Utils/PromQL/PromQLLabelOrigins";
import { PromQLMatchType } from "../../../../Utils/PromQL/PromQLAst";
import {
  PromQLSeriesKind,
  resolvePromQLMetricName,
} from "../../../../Utils/PromQL/PromQLMetricNames";
import { describe, expect, test } from "@jest/globals";

/*
 * WHAT A PROMQL EXPRESSION'S SERIES CAME FROM, THROUGH THE ENGINE (#10559).
 *
 * The source a PromQL monitor reads with records, row by row, which
 * attributes made each label (PromQLLabelOrigins); the engine then does
 * what the expression says - selects, filters, aggregates, rates, joins,
 * relabels - and each series it answers is read back to the attributes its
 * labels came from. Real engine, real source, real row reading; the rows
 * are stored rows as ClickHouse answers them.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "6a1f0c2e-0000-4000-8000-000000010559",
);

const MINUTE: number = 60_000;
// Every row is read between 0 and 10 minutes; the expressions are read at 10.
const END_MS: number = 10 * MINUTE;

const WEB_01: Record<string, string> = {
  "resource.host.name": "web-01",
  "resource.os.type": "windows",
};

const WEB_02: Record<string, string> = {
  "resource.host.name": "web-02",
  "resource.os.type": "windows",
};

const CHECKOUT: Record<string, string> = {
  "resource.service.name": "checkout",
  "resource.service.namespace": "shop",
  "resource.service.instance.id": "checkout-7f9c",
  "resource.host.name": "app-01",
};

interface StoredRow {
  name: string;
  pointType: "Gauge" | "Sum" | "Histogram" | "Summary";
  attributes: Record<string, string | number>;
  minute: number;
  value?: number | undefined;
  bucketCounts?: Array<number> | undefined;
  explicitBounds?: Array<number> | undefined;
  count?: number | undefined;
  sum?: number | undefined;
  summaryQuantiles?: Array<number> | undefined;
  summaryValues?: Array<number> | undefined;
}

// A row as ClickHouse answers it in JSON (64-bit numbers as strings).
function stored(row: StoredRow): JSONObject {
  return {
    name: row.name,
    metricPointType: row.pointType,
    aggregationTemporality: row.pointType === "Gauge" ? null : "Cumulative",
    attributes: row.attributes,
    timestampMs: String(row.minute * MINUTE),
    value: row.value ?? null,
    count: row.count ?? null,
    sum: row.sum ?? null,
    bucketCounts: (row.bucketCounts || []).map(String),
    explicitBounds: row.explicitBounds || [],
    summaryQuantiles: row.summaryQuantiles || [],
    summaryValues: row.summaryValues || [],
  };
}

// One row a minute through the window.
function everyMinute(
  row: Omit<StoredRow, "minute">,
  value: (minute: number) => Partial<StoredRow>,
): Array<JSONObject> {
  const rows: Array<JSONObject> = [];

  for (let minute: number = 1; minute <= 10; minute++) {
    rows.push(stored({ ...row, minute, ...value(minute) }));
  }

  return rows;
}

const ROWS: Array<JSONObject> = [
  // Windows services, as the host agent sends them: 4 is running.
  ...everyMinute(
    {
      name: "windows.service.status",
      pointType: "Gauge",
      attributes: { name: "Spooler", startup_mode: "auto", ...WEB_01 },
    },
    () => {
      return { value: 1 };
    },
  ),
  ...everyMinute(
    {
      name: "windows.service.status",
      pointType: "Gauge",
      attributes: { name: "Spooler", startup_mode: "auto", ...WEB_02 },
    },
    () => {
      return { value: 4 };
    },
  ),
  // A service's request durations, an SDK's histogram.
  ...everyMinute(
    {
      name: "http.server.request.duration",
      pointType: "Histogram",
      attributes: {
        "http.route": "/api/orders",
        "http.request.method": "GET",
        ...CHECKOUT,
      },
    },
    (minute: number) => {
      return {
        bucketCounts: [10 * minute, 5 * minute, 2 * minute],
        explicitBounds: [0.1, 1],
        count: 17 * minute,
        sum: 9 * minute,
      };
    },
  ),
  // The same counter from an SDK (dotted) and from remote write (underscored).
  ...everyMinute(
    {
      name: "orders",
      pointType: "Sum",
      attributes: { "tenant.id": "t-1", ...CHECKOUT },
    },
    (minute: number) => {
      return { value: 100 * minute };
    },
  ),
  ...everyMinute(
    {
      name: "orders",
      pointType: "Sum",
      attributes: {
        tenant_id: "t-2",
        job: "orders-legacy",
        instance: "10.0.0.7:9100",
      },
    },
    (minute: number) => {
      return { value: 10 * minute };
    },
  ),
  // A summary's quantiles.
  ...everyMinute(
    {
      name: "rpc.duration",
      pointType: "Summary",
      attributes: { "rpc.method": "Charge", ...CHECKOUT },
    },
    () => {
      return {
        summaryQuantiles: [0.5, 0.99],
        summaryValues: [0.12, 0.48],
        count: 10,
        sum: 2,
      };
    },
  ),
];

const STORED_METRICS: Array<{ name: string; unit?: string }> = [
  { name: "windows.service.status" },
  { name: "http.server.request.duration", unit: "s" },
  { name: "orders" },
  { name: "rpc.duration", unit: "s" },
];

interface Read {
  series: Array<PromQLMatrixResultSeries>;
  origins: PromQLLabelOrigins;
}

// An expression read as a PromQL monitor reads it, every minute to its end.
async function read(expression: string): Promise<Read> {
  const origins: PromQLLabelOrigins = new PromQLLabelOrigins();
  const result: PromQLQueryResult = await new PromQLEngine(
    new PromQLMetricSeriesSource({
      projectId: PROJECT_ID,
      serviceFilter: {},
      listStoredNames: async () => {
        return STORED_METRICS;
      },
      readRows: async (_statement: Statement): Promise<Array<JSONObject>> => {
        return ROWS;
      },
      labelOrigins: origins,
    }),
  ).rangeQuery(expression, END_MS - 4 * MINUTE, END_MS, MINUTE);

  expect(result.resultType).toBe(PromQLResultType.Matrix);

  return {
    series: result.resultType === PromQLResultType.Matrix ? result.series : [],
    origins,
  };
}

// Each series the expression answers, by its labels, read back.
async function readBack(
  expression: string,
): Promise<Array<{ labels: JSONObject; read: SeriesLabelAttributes }>> {
  const { series, origins } = await read(expression);

  return series
    .map((item: PromQLMatrixResultSeries) => {
      const labels: JSONObject = { ...item.labels };
      delete labels["__name__"];
      return { labels, read: origins.attributesOf(labels) };
    })
    .sort((a: { labels: JSONObject }, b: { labels: JSONObject }): number => {
      return JSON.stringify(a.labels).localeCompare(JSON.stringify(b.labels));
    });
}

describe("a series the expression selects", () => {
  test("a Windows service on its host: its service's name, its host's, as stored", async () => {
    expect(
      await readBack('windows_service_status{name="Spooler"} != 4'),
    ).toEqual([
      {
        labels: {
          name: "Spooler",
          resource_host_name: "web-01",
          resource_os_type: "windows",
          startup_mode: "auto",
        },
        read: {
          attributes: {
            name: "Spooler",
            "resource.host.name": "web-01",
            "resource.os.type": "windows",
            startup_mode: "auto",
          },
          notCarried: [],
        },
      },
    ]);
  });

  test("a service's: job and instance are its resource's service", async () => {
    const [series] = await readBack('rate(orders_total{tenant_id="t-1"}[5m])');

    expect(series!.read.attributes).toEqual({
      "resource.host.name": "app-01",
      "resource.service.instance.id": "checkout-7f9c",
      "resource.service.name": "checkout",
      "resource.service.namespace": "shop",
      "tenant.id": "t-1",
    });
    expect(series!.read.notCarried).toEqual([]);
  });
});

describe("a dotted key and an underscored one, one label", () => {
  test("each series is read back to the key its own rows had", async () => {
    const series: Array<{ labels: JSONObject; read: SeriesLabelAttributes }> =
      await readBack("sum by (tenant_id) (rate(orders_total[5m]))");

    expect(
      series.map(
        (item: { labels: JSONObject; read: SeriesLabelAttributes }) => {
          return [item.labels, item.read];
        },
      ),
    ).toEqual([
      [
        { tenant_id: "t-1" },
        { attributes: { "tenant.id": "t-1" }, notCarried: [] },
      ],
      [
        { tenant_id: "t-2" },
        { attributes: { tenant_id: "t-2" }, notCarried: [] },
      ],
    ]);
  });

  test("a remote-written series' job and instance are its own attributes", async () => {
    const [series] = await readBack('orders_total{tenant_id="t-2"} > 0');

    expect(series!.read.attributes).toEqual({
      instance: "10.0.0.7:9100",
      job: "orders-legacy",
      tenant_id: "t-2",
    });
  });
});

describe("labels only a metric has", () => {
  test("a histogram bucket's le is left out; the rest is read back", async () => {
    const series: Array<{ labels: JSONObject; read: SeriesLabelAttributes }> =
      await readBack(
        'http_server_request_duration_seconds_bucket{http_route="/api/orders"} > 0',
      );

    expect(series).toHaveLength(3);

    for (const item of series) {
      expect(item.read.notCarried).toEqual(["le"]);
      expect(item.read.attributes).toEqual({
        "http.request.method": "GET",
        "http.route": "/api/orders",
        "resource.host.name": "app-01",
        "resource.service.instance.id": "checkout-7f9c",
        "resource.service.name": "checkout",
        "resource.service.namespace": "shop",
      });
    }
  });

  test("histogram_quantile takes le away, and leaves the route and the service", async () => {
    expect(
      await readBack(
        "histogram_quantile(0.99, sum by (le, http_route, job) (rate(http_server_request_duration_seconds_bucket[5m])))",
      ),
    ).toEqual([
      {
        labels: { http_route: "/api/orders", job: "shop/checkout" },
        read: {
          attributes: {
            "http.route": "/api/orders",
            "resource.service.namespace": "shop",
            "resource.service.name": "checkout",
          },
          notCarried: [],
        },
      },
    ]);
  });

  test("a summary's quantile is left out", async () => {
    const series: Array<{ labels: JSONObject; read: SeriesLabelAttributes }> =
      await readBack('rpc_duration_seconds{rpc_method="Charge"} > 0');

    expect(
      series.map(
        (item: { labels: JSONObject; read: SeriesLabelAttributes }) => {
          return [item.labels["quantile"], item.read.notCarried];
        },
      ),
    ).toEqual([
      ["0.5", ["quantile"]],
      ["0.99", ["quantile"]],
    ]);
    expect(series[0]!.read.attributes["rpc.method"]).toBe("Charge");
  });
});

describe("labels the expression makes", () => {
  test("label_replace's new label is left out; the labels it kept are read back", async () => {
    const [series] = await readBack(
      'label_replace(windows_service_status{name="Spooler", resource_host_name="web-01"}, "team", "payments", "", "")',
    );

    expect(series!.read.notCarried).toEqual(["team"]);
    expect(series!.read.attributes["resource.host.name"]).toBe("web-01");
  });

  test("label_replace's copy of a value into a label of another name is left out", async () => {
    const [series] = await readBack(
      'label_replace(windows_service_status{name="Spooler", resource_host_name="web-01"}, "host", "$1", "resource_host_name", "(.*)")',
    );

    expect(series!.labels["host"]).toBe("web-01");
    expect(series!.read.notCarried).toEqual(["host"]);
  });

  test("count_values' label is no attribute's", async () => {
    const [series] = await readBack(
      'count_values("status", windows_service_status{name="Spooler"})',
    );

    expect(series!.labels).toEqual({ status: "1" });
    expect(series!.read).toEqual({ attributes: {}, notCarried: ["status"] });
  });

  test("a join's labels from the other side are read back to that side's rows", async () => {
    const [series] = await readBack(
      'windows_service_status{name="Spooler", resource_host_name="web-01"} * on (resource_host_name) group_left (resource_os_type) (windows_service_status{resource_host_name="web-01"})',
    );

    expect(series!.read.attributes).toMatchObject({
      "resource.host.name": "web-01",
      "resource.os.type": "windows",
    });
    expect(series!.read.notCarried).toEqual([]);
  });
});

describe("what is recorded", () => {
  test("only the rows of series the selector keeps: another host's rows make nothing ambiguous", () => {
    const origins: PromQLLabelOrigins = new PromQLLabelOrigins();
    const rows: Array<PromQLMetricRow> = [
      { name: "orders", attributes: { "tenant.id": "t-9" }, value: 1 },
      // Kept out by the matcher below: had it counted, t-9 would be ambiguous.
      {
        name: "orders",
        attributes: { tenant_id: "t-9", shard: "b" },
        value: 1,
      },
    ].map(
      (data: {
        name: string;
        attributes: Record<string, string>;
        value: number;
      }): PromQLMetricRow => {
        return parsePromQLMetricRow({
          name: data.name,
          metricPointType: "Gauge",
          attributes: data.attributes,
          timestampMs: String(MINUTE),
          value: data.value,
        });
      },
    );

    promQLSeriesFromRows({
      rows,
      requests: resolvePromQLMetricName("orders", ["orders"]),
      matchers: [
        { name: "__name__", type: PromQLMatchType.Equal, value: "orders" },
        { name: "shard", type: PromQLMatchType.Equal, value: "" },
      ],
      startTimeMs: 0,
      endTimeMs: END_MS,
      labelOrigins: origins,
    });

    expect(origins.originOf("tenant_id", "t-9")).toEqual([
      { key: "tenant.id", value: "t-9" },
    ]);
  });

  test("a histogram row is recorded once for all its buckets, and its series' le never", () => {
    const origins: PromQLLabelOrigins = new PromQLLabelOrigins();

    promQLSeriesFromRows({
      rows: [
        parsePromQLMetricRow({
          name: "latency",
          metricPointType: "Histogram",
          attributes: { "http.route": "/" },
          timestampMs: String(MINUTE),
          bucketCounts: ["1", "2"],
          explicitBounds: [0.5],
          count: "3",
          sum: "1",
        }),
      ],
      requests: [
        {
          storedName: "latency",
          kind: PromQLSeriesKind.Bucket,
          seriesName: "latency_bucket",
        },
      ],
      matchers: [],
      startTimeMs: 0,
      endTimeMs: END_MS,
      labelOrigins: origins,
    });

    expect(origins.originOf("http_route", "/")).toEqual([
      { key: "http.route", value: "/" },
    ]);
    expect(origins.originOf("le", "0.5")).toBeNull();
  });

  test("a row outside the window, of a kept series, is what its series came from too", () => {
    const origins: PromQLLabelOrigins = new PromQLLabelOrigins();

    promQLSeriesFromRows({
      rows: [
        parsePromQLMetricRow({
          name: "orders",
          metricPointType: "Gauge",
          attributes: { "tenant.id": "t-1" },
          timestampMs: String(20 * MINUTE),
          value: 1,
        }),
      ],
      requests: resolvePromQLMetricName("orders", ["orders"]),
      matchers: [],
      startTimeMs: 0,
      endTimeMs: END_MS,
      labelOrigins: origins,
    });

    expect(origins.originOf("tenant_id", "t-1")).toEqual([
      { key: "tenant.id", value: "t-1" },
    ]);
  });

  test("not asked, nothing is recorded, and the series are the same", () => {
    const rows: Array<PromQLMetricRow> = ROWS.map(
      (row: JSONObject): PromQLMetricRow => {
        return parsePromQLMetricRow(row as Record<string, unknown>);
      },
    );
    const data: Parameters<typeof promQLSeriesFromRows>[0] = {
      rows,
      requests: resolvePromQLMetricName("windows_service_status", [
        "windows.service.status",
      ]),
      matchers: [],
      startTimeMs: 0,
      endTimeMs: END_MS,
    };

    expect(
      promQLSeriesFromRows({ ...data, labelOrigins: new PromQLLabelOrigins() }),
    ).toEqual(promQLSeriesFromRows(data));
  });
});
