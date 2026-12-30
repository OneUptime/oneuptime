/*
 * The fixture's third dashboard ("Checkout", Past 1 Hour): PromQL queries
 * over the project's metrics that come back empty, each for a reason of its
 * own (issue #22007), shared by the dashboard inside OneUptime
 * (AppFixture.js) and the public one (PublicFixture.js).
 *
 *   requests  a Value: a metric's name typed wrong, with two names like it
 *   visits    a Value of the least height: a name that nothing is like
 *   paid      a Value with a result, so nothing is asked about it
 *   standby   a Value with words of its own for no data
 *   stock     a Value on an outside system, which is not OneUptime's to explain
 *   cpu       a gauge: a label that the metric does not have
 *   errors    a chart: a metric with no data in the time range
 *   orders    a chart: a range too short for rate()
 *   puts      a table: a label value that no series has
 *   latency   a table: a percentile whose query leaves out the label `le`
 *
 * WHY_EMPTY is what the server says of each, by the query, in the shape its
 * own tests hold it to (rust/crates/ou-analytics-api/tests/fixtures/
 * empty_promql_reasons.json). The Metrics page's PromQL tab is answered from
 * the same queries, in the Prometheus format.
 */
import ObjectID from "Common/Types/ObjectID";
import DashboardDataSourceChartComponentUtil from "Common/Utils/Dashboard/Components/DashboardDataSourceChartComponent";
import DashboardDataSourceGaugeComponentUtil from "Common/Utils/Dashboard/Components/DashboardDataSourceGaugeComponent";
import DashboardDataSourceTableComponentUtil from "Common/Utils/Dashboard/Components/DashboardDataSourceTableComponent";
import DashboardDataSourceValueComponentUtil from "Common/Utils/Dashboard/Components/DashboardDataSourceValueComponent";
import { PROJECT_METRICS_DATA_SOURCE_ID } from "Common/Types/DataSource/ProjectMetricsDataSource";

export const EMPTY_QUERIES_DASHBOARD_ID =
  "db000000-0000-4000-8000-000000022007";

// An outside system: a PostgreSQL database.
const WAREHOUSE_ID = "d0000000-0000-4000-8000-000000022007";

export const EMPTY_QUERIES_WIDGETS = {
  requests: "c0000000-0000-4000-8000-000022007a01",
  visits: "c0000000-0000-4000-8000-000022007a02",
  paid: "c0000000-0000-4000-8000-000022007a03",
  standby: "c0000000-0000-4000-8000-000022007a04",
  stock: "c0000000-0000-4000-8000-000022007a05",
  cpu: "c0000000-0000-4000-8000-000022007a06",
  errors: "c0000000-0000-4000-8000-000022007a07",
  orders: "c0000000-0000-4000-8000-000022007a08",
  puts: "c0000000-0000-4000-8000-000022007a09",
  latency: "c0000000-0000-4000-8000-000022007a10",
};

const QUERIES = {
  requests: "sum(rate(http_requsts_total[5m]))",
  visits: "sum(visits_total)",
  paid: "sum(rate(payments_total[5m]))",
  standby: "max(standby_replica_lag_seconds)",
  stock: "SELECT now() AS time, count(*) AS value FROM stock WHERE left_in = 0",
  cpu: 'max(system_cpu_utilization_ratio{hst="checkout-1"})',
  errors: "sum by (job) (rate(checkout_errors_total[5m]))",
  orders: "rate(orders_placed_total[1m])",
  puts: 'sum by (job) (rate(http_requests_total{method="PUT"}[5m]))',
  latency:
    "histogram_quantile(0.95, sum by (job) (rate(checkout_duration_seconds_bucket[5m])))",
};

const WHY_EMPTY = {
  [QUERIES.requests]: {
    kind: "UnknownMetric",
    metric: "http_requsts_total",
    suggestions: ["http_requests_total", "http_requests_in_flight"],
  },
  [QUERIES.visits]: {
    kind: "UnknownMetric",
    metric: "visits_total",
    suggestions: [],
  },
  [QUERIES.standby]: { kind: "NoData", metric: "standby_replica_lag_seconds" },
  [QUERIES.cpu]: {
    kind: "MissingLabels",
    metric: "system_cpu_utilization_ratio",
    missing: ["hst"],
    labels: ["host_id", "host_name", "host_arch", "state", "cpu"],
    moreLabels: 6,
  },
  [QUERIES.errors]: { kind: "NoData", metric: "checkout_errors_total" },
  [QUERIES.orders]: {
    kind: "ShortRange",
    metric: "orders_placed_total",
    function: "rate",
    range: "1m",
    enough: "5m",
  },
  [QUERIES.puts]: {
    kind: "NoMatch",
    metric: "http_requests_total",
    matchers: ['method="PUT"'],
  },
  [QUERIES.latency]: { kind: "NoBucketLabel" },
};

export const emptyQueryReasons = (query) => {
  return WHY_EMPTY[query] ? [WHY_EMPTY[query]] : [];
};

// The project's metrics, as PromQL names them: what the editors list.
export const EMPTY_QUERIES_METRIC_NAMES = [
  "checkout_duration_seconds_bucket",
  "checkout_errors_total",
  "http_requests_in_flight",
  "http_requests_total",
  "orders_placed_total",
  "payments_total",
  "standby_replica_lag_seconds",
  "system_cpu_utilization_ratio",
];

export const EMPTY_QUERIES_DATA_SOURCES = [
  {
    _type: "DataSource",
    _id: WAREHOUSE_ID,
    name: "Warehouse",
    dataSourceType: "PostgreSQL",
  },
];

const place = (component, data) => {
  component.componentId = new ObjectID(EMPTY_QUERIES_WIDGETS[data.name]);
  component.topInDashboardUnits = data.top;
  component.leftInDashboardUnits = data.left;
  component.widthInDashboardUnits = data.width;
  component.heightInDashboardUnits = data.height;
  component.arguments = { ...component.arguments, ...data.arguments };
  return component;
};

const query = (name) => {
  return {
    id: name,
    dataSourceId:
      name === "stock" ? WAREHOUSE_ID : PROJECT_METRICS_DATA_SOURCE_ID,
    query: QUERIES[name],
  };
};

const value = (name, title, data) => {
  return place(DashboardDataSourceValueComponentUtil.getDefaultComponent(), {
    name,
    width: 3,
    height: 2,
    ...data,
    arguments: { title, query: query(name), ...data.arguments },
  });
};

const chart = (name, chartTitle, data) => {
  return place(DashboardDataSourceChartComponentUtil.getDefaultComponent(), {
    name,
    height: 3,
    ...data,
    arguments: { chartTitle, chartType: "Line", queries: [query(name)] },
  });
};

const table = (name, tableTitle, data) => {
  return place(DashboardDataSourceTableComponentUtil.getDefaultComponent(), {
    name,
    width: 6,
    height: 3,
    ...data,
    arguments: { tableTitle, query: query(name) },
  });
};

export const buildEmptyQueriesConfig = () => {
  return {
    _type: "DashboardViewConfig",
    components: [
      value("requests", "Requests per second", { top: 0, left: 0 }),
      value("paid", "Payments per second", { top: 0, left: 3 }),
      value("standby", "Standby lag", {
        top: 0,
        left: 6,
        arguments: {
          valueMappings: {
            mappings: [{ match: "NoData", text: "NO STANDBY" }],
          },
        },
      }),
      value("stock", "Out of stock", { top: 0, left: 9 }),
      place(DashboardDataSourceGaugeComponentUtil.getDefaultComponent(), {
        name: "cpu",
        top: 2,
        left: 0,
        width: 4,
        height: 3,
        arguments: {
          gaugeTitle: "Processor in use",
          query: query("cpu"),
          maxValue: 1,
        },
      }),
      chart("errors", "Errors by service", { top: 2, left: 4, width: 8 }),
      chart("orders", "Orders per second", { top: 5, left: 0, width: 6 }),
      table("puts", "Changes by service", { top: 5, left: 6 }),
      table("latency", "Slowest checkouts", { top: 8, left: 0 }),
      value("visits", "Visits", { top: 8, left: 6, width: 3, height: 1 }),
    ],
    heightInDashboardUnits: 11,
    timeRange: "Past 1 Hour",
  };
};

/*
 * The board as the server sends it to a visitor of the public page: without
 * the widget that reads an outside system.
 */
export const buildPublicEmptyQueriesConfig = () => {
  const config = buildEmptyQueriesConfig();

  config.components = config.components.filter((component) => {
    return String(component.componentId) !== EMPTY_QUERIES_WIDGETS.stock;
  });

  return config;
};

const MINUTE = 60 * 1000;

// About 42 a second, one point a minute; the last of them is 42.
const pointsOf = (now) => {
  return Array.from({ length: 60 }, (_, index) => {
    const minutesAgo = 59 - index;

    return {
      time: now - minutesAgo * MINUTE,
      value: 42 + 6 * Math.sin(minutesAgo / 6),
    };
  });
};

// The first query with the first of the names that are suggested for its own.
const CORRECTED = QUERIES.requests.replace(
  "http_requsts_total",
  "http_requests_total",
);

// The queries with a result: the one that works, and the one put right.
const hasResult = (text) => {
  return text === QUERIES.paid || text === CORRECTED;
};

// A widget's query, as the server shapes its answer.
export const emptyQueriesAnswer = (data) => {
  const points = hasResult(data.query) ? pointsOf(data.now) : [];

  if (data.resultKind === "Table") {
    return {
      columns: [
        { key: "value", title: "value", type: "Number" },
        {
          key: "timestamp",
          title: "timestamp",
          type: "Date",
          isQueryTime: true,
        },
      ],
      rows: points.slice(-1).map((point) => {
        return {
          value: point.value,
          timestamp: new Date(point.time).toISOString(),
        };
      }),
      truncated: false,
    };
  }

  return {
    data: points.map((point) => {
      return {
        timestamp: new Date(point.time).toISOString(),
        value: point.value,
        attributes: {},
      };
    }),
    truncated: false,
  };
};

// A widget's own query, by the widget's id: the public page sends no text.
export const publicEmptyQueriesAnswer = (data) => {
  const [name] =
    Object.entries(EMPTY_QUERIES_WIDGETS).find(([, id]) => {
      return id === data.componentId;
    }) || [];

  if (!name || name === "stock") {
    return null;
  }

  return emptyQueriesAnswer({
    query: QUERIES[name],
    resultKind: ["puts", "latency"].includes(name) ? "Table" : "TimeSeries",
    now: data.now,
  });
};

/*
 * The PromQL tab's query as the Prometheus API answers it: a graph's over the
 * time range, a table's at its end.
 */
export const prometheusAnswer = (data) => {
  const points = hasResult(data.query) ? pointsOf(data.now) : [];
  const written = points.map((point) => {
    return [point.time / 1000, String(point.value)];
  });
  const isRange = data.path === "/query_range";

  return {
    status: "success",
    data: {
      resultType: isRange ? "matrix" : "vector",
      result:
        written.length === 0
          ? []
          : [
              isRange
                ? { metric: {}, values: written }
                : { metric: {}, value: written[written.length - 1] },
            ],
    },
  };
};
