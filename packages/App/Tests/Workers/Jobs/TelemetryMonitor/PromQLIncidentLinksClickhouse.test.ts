import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Log from "Common/Models/AnalyticsModels/Log";
import Metric from "Common/Models/AnalyticsModels/Metric";
import Span, { SpanStatus } from "Common/Models/AnalyticsModels/Span";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import Dictionary from "Common/Types/Dictionary";
import OneUptimeDate from "Common/Types/Date";
import FilterCondition from "Common/Types/Filter/FilterCondition";
import { JSONObject } from "Common/Types/JSON";
import {
  CheckOn,
  CriteriaFilter,
  EvaluateOverTimeType,
  FilterType,
} from "Common/Types/Monitor/CriteriaFilter";
import MetricCriteriaContext from "Common/Types/Monitor/MetricMonitor/MetricCriteriaContext";
import MetricMonitorResponse from "Common/Types/Monitor/MetricMonitor/MetricMonitorResponse";
import MonitorCriteria from "Common/Types/Monitor/MonitorCriteria";
import MonitorCriteriaInstance from "Common/Types/Monitor/MonitorCriteriaInstance";
import MonitorEvaluationSummary from "Common/Types/Monitor/MonitorEvaluationSummary";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import {
  MetricMonitorQueryLanguage,
  PROMQL_METRIC_ALIAS,
} from "Common/Types/Monitor/MonitorStepMetricMonitor";
import MonitorType from "Common/Types/Monitor/MonitorType";
import ObjectID from "Common/Types/ObjectID";
import ProbeApiIngestResponse, {
  PerSeriesCriteriaMatch,
} from "Common/Types/Probe/ProbeApiIngestResponse";
import RollingTime from "Common/Types/RollingTime/RollingTime";
import {
  CrossSignalQueryParams,
  toLogsExplorerQueryParams,
  toTracesExplorerQueryParams,
} from "Common/Utils/Telemetry/CrossSignalScope";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * ------------------------------------------------------------------
 * #10559 against a real ClickHouse server: a PromQL monitor's incident
 * opens the logs and the spans of the series that breached.
 *
 * A Metrics monitor written in PromQL names each series by its labels,
 * which spell its attributes the way PromQL does: `resource.host.name` is
 * `resource_host_name`, `job` is made from the resource's service, a
 * histogram's bucket is `le`. Its root cause's Open logs and Open traces
 * were scoped by those labels as if they were the attributes' keys, so on
 * every PromQL incident both opened empty. They are now scoped by the
 * attributes each label came from, in the rows the check read.
 *
 * REAL: the metrics, logs and spans, stored in ClickHouse; the worker's
 * PromQL check over them (monitorPromQLMetric, its source and the engine);
 * the evaluator that judges each series and builds its links; each link
 * opened as its explorer opens it - the logs explorer's compile of its
 * chips (applyLogsFacetFiltersToQuery), the traces explorer's parse of its
 * search (parseTraceSearch, compileTraceAttributeFilters) - and the logs
 * and spans those queries read (LogService, SpanService).
 *
 * Each series is one kind of label: a resource's attributes and a metric's
 * own (an HTTP route on a host), a histogram's le and a summary's quantile
 * (only a metric has them), job and instance (the resource's service), a
 * dotted key beside an underscored one (an SDK's tenant.id and a
 * Prometheus sender's tenant_id), and a Windows service's `name`, which is
 * also the name of a span's own column. The links as main wrote them -
 * the series' labels as keys - find none of the logs and none of the spans.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server:
 *
 *   docker run -d --rm -p 18124:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18124 \
 *     npx jest Tests/Workers/Jobs/TelemetryMonitor/PromQLIncidentLinksClickhouse.test.ts
 * ------------------------------------------------------------------
 */

jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: { addJob: jest.fn() },
    QueueName: { Telemetry: "Telemetry" },
  };
});

jest.mock("Common/Server/Utils/VM/VMRunner", () => {
  return { __esModule: true, default: {} };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

// The metric catalog is Postgres': the metrics stored below, with their units.
jest.mock("Common/Server/Services/MetricTypeService", () => {
  return { __esModule: true, default: { findBy: jest.fn() } };
});

import MetricService from "Common/Server/Services/MetricService";
import MetricTypeService from "Common/Server/Services/MetricTypeService";
import LogService from "Common/Server/Services/LogService";
import SpanService from "Common/Server/Services/SpanService";
import AnalyticsDatabaseService from "Common/Server/Services/AnalyticsDatabaseService";
import MonitorCriteriaEvaluator, {
  TelemetryExplorerDeepLink,
} from "Common/Server/Utils/Monitor/MonitorCriteriaEvaluator";
import { monitorPromQLMetric } from "../../../../FeatureSet/Workers/Jobs/TelemetryMonitor/PromQLMetricMonitor";

type LogsPivotModule =
  typeof import("../../../../FeatureSet/Dashboard/src/Utils/LogsCrossSignalPivot");
type TracesSearchModule =
  typeof import("../../../../FeatureSet/Dashboard/src/Components/Traces/TracesSearchCompile");

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(180000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `promql_links_test_${process.pid}_${Date.now()}`;

const MINUTE: number = 60 * 1000;
// The check's clock; every metric point is read in the half hour before it.
const NOW: Date = new Date(Math.floor(Date.now() / MINUTE) * MINUTE);

const PROJECT_ID: ObjectID = new ObjectID(
  "5a670000-0000-4000-8000-000000010559",
);
const CHECKOUT_ID: string = "5a670000-0000-4000-8000-000000000101";
const PAYMENTS_ID: string = "5a670000-0000-4000-8000-000000000102";
const LEGACY_ID: string = "5a670000-0000-4000-8000-000000000103";
const HOST_AGENT_ID: string = "5a670000-0000-4000-8000-000000000104";

const retentionDate: string = OneUptimeDate.toClickhouseDateTime(
  OneUptimeDate.addRemoveDays(new Date(), 30),
).substring(0, 10);

function minutesAgo(minutes: number): Date {
  return new Date(NOW.getTime() - minutes * MINUTE);
}

function hex(seed: number, length: number): string {
  return seed.toString(16).padStart(length, "0").slice(-length);
}

/*
 * ------------------------------------------------------------------
 * The metrics, as ingest stores them: a resource's attributes under
 * `resource.`, a point's own unprefixed, a Prometheus sender's labels as
 * they came (with job and instance also its resource's service).
 * ------------------------------------------------------------------
 */

const CHECKOUT_ON_WEB_01: Dictionary<string> = {
  "resource.service.name": "checkout",
  "resource.host.name": "web-01",
};

const CHECKOUT_ON_WEB_02: Dictionary<string> = {
  "resource.service.name": "checkout",
  "resource.host.name": "web-02",
};

const PAYMENTS_ON_WEB_01: Dictionary<string> = {
  "resource.service.name": "payments",
  "resource.host.name": "web-01",
};

interface MetricPoint {
  serviceId: string;
  name: string;
  pointType: "Gauge" | "Sum" | "Histogram" | "Summary";
  attributes: Dictionary<string>;
  at: Date;
  value?: number | undefined;
  isMonotonic?: boolean | undefined;
  count?: number | undefined;
  sum?: number | undefined;
  bucketCounts?: Array<number> | undefined;
  explicitBounds?: Array<number> | undefined;
  summaryQuantiles?: Array<number> | undefined;
  summaryValues?: Array<number> | undefined;
}

function metricRow(point: MetricPoint): JSONObject {
  return {
    projectId: PROJECT_ID.toString(),
    primaryEntityId: point.serviceId,
    primaryEntityType: "Service",
    name: point.name,
    aggregationTemporality: point.pointType === "Gauge" ? "" : "Cumulative",
    metricPointType: point.pointType,
    time: OneUptimeDate.toClickhouseDateTime64(point.at),
    timeUnixNano: String(point.at.getTime() * 1000000),
    attributes: point.attributes,
    attributeKeys: Object.keys(point.attributes).sort(),
    isMonotonic: Boolean(point.isMonotonic),
    count: point.count ?? null,
    sum: point.sum ?? null,
    value: point.value ?? null,
    bucketCounts: point.bucketCounts || [],
    explicitBounds: point.explicitBounds || [],
    summaryQuantiles: point.summaryQuantiles || [],
    summaryValues: point.summaryValues || [],
    retentionDate,
  };
}

// A point a minute through the half hour before the check, minute 30 the oldest.
function halfHourOf(
  point: Omit<MetricPoint, "at">,
  at: (minute: number) => Partial<MetricPoint>,
): Array<JSONObject> {
  const rows: Array<JSONObject> = [];

  for (let minute: number = 30; minute >= 0; minute--) {
    const elapsed: number = 30 - minute;
    rows.push(metricRow({ ...point, at: minutesAgo(minute), ...at(elapsed) }));
  }

  return rows;
}

const HTTP_ROUTE: Dictionary<string> = {
  "http.route": "/api/orders",
  "http.request.method": "POST",
};

function fixtureMetrics(): Array<JSONObject> {
  return [
    // An SDK's request durations: slow on web-01 (above 1 s), fast on web-02.
    ...halfHourOf(
      {
        serviceId: CHECKOUT_ID,
        name: "http.server.request.duration",
        pointType: "Histogram",
        attributes: {
          ...HTTP_ROUTE,
          "http.response.status_code": "500",
          ...CHECKOUT_ON_WEB_01,
        },
      },
      (elapsed: number) => {
        return {
          bucketCounts: [0, 0, 6 * elapsed, 0],
          explicitBounds: [0.5, 1, 2.5],
          count: 6 * elapsed,
          sum: 10 * elapsed,
        };
      },
    ),
    ...halfHourOf(
      {
        serviceId: CHECKOUT_ID,
        name: "http.server.request.duration",
        pointType: "Histogram",
        attributes: {
          ...HTTP_ROUTE,
          "http.response.status_code": "200",
          ...CHECKOUT_ON_WEB_02,
        },
      },
      (elapsed: number) => {
        return {
          bucketCounts: [6 * elapsed, 0, 0, 0],
          explicitBounds: [0.5, 1, 2.5],
          count: 6 * elapsed,
          sum: elapsed,
        };
      },
    ),
    // A summary: Charge's 99th percentile is slow, Refund's is not.
    ...["Charge", "Refund"].flatMap((method: string): Array<JSONObject> => {
      return halfHourOf(
        {
          serviceId: PAYMENTS_ID,
          name: "rpc.server.duration",
          pointType: "Summary",
          attributes: { "rpc.method": method, ...PAYMENTS_ON_WEB_01 },
        },
        () => {
          return {
            summaryQuantiles: [0.5, 0.99],
            summaryValues: method === "Charge" ? [0.2, 0.9] : [0.1, 0.3],
            count: 10,
            sum: 2,
          };
        },
      );
    }),
    // The same counter from an SDK, keyed tenant.id...
    ...halfHourOf(
      {
        serviceId: CHECKOUT_ID,
        name: "orders",
        pointType: "Sum",
        isMonotonic: true,
        attributes: { "tenant.id": "t-1", ...CHECKOUT_ON_WEB_01 },
      },
      (elapsed: number) => {
        return { value: 60 * elapsed };
      },
    ),
    // ...and from a Prometheus server, by remote write, keyed tenant_id.
    ...halfHourOf(
      {
        serviceId: LEGACY_ID,
        name: "orders_total",
        pointType: "Sum",
        isMonotonic: true,
        attributes: {
          tenant_id: "t-2",
          job: "legacy",
          instance: "legacy-1:9100",
          "resource.service.name": "legacy",
          "resource.service.instance.id": "legacy-1:9100",
        },
      },
      (elapsed: number) => {
        return { value: 120 * elapsed };
      },
    ),
    // A Windows service, as the host agent sends it: stopped on web-01.
    ...["web-01", "web-02"].flatMap((host: string): Array<JSONObject> => {
      return halfHourOf(
        {
          serviceId: HOST_AGENT_ID,
          name: "windows.service.status",
          pointType: "Gauge",
          attributes: {
            name: "Spooler",
            startup_mode: "auto",
            "resource.host.name": host,
          },
        },
        () => {
          return { value: host === "web-01" ? 1 : 4 };
        },
      );
    }),
  ];
}

const METRIC_CATALOG: Array<JSONObject> = [
  { name: "http.server.request.duration", unit: "s", isMonotonic: false },
  { name: "rpc.server.duration", unit: "s", isMonotonic: false },
  { name: "orders", unit: "{order}", isMonotonic: true },
  { name: "orders_total", unit: "", isMonotonic: true },
  { name: "windows.service.status", unit: "", isMonotonic: false },
];

/*
 * ------------------------------------------------------------------
 * The logs and the spans, each named by what it is (`fixture.id`) and
 * written ten minutes before the check, inside every link's window.
 * ------------------------------------------------------------------
 */

interface Telemetry {
  id: string;
  serviceId: string;
  attributes: Dictionary<string>;
  // A span's own name; a log line's body.
  text: string;
}

const LOGS: Array<Telemetry> = [
  // The slow route on web-01, and what is beside it.
  {
    id: "orders-on-web-01",
    serviceId: CHECKOUT_ID,
    attributes: {
      ...HTTP_ROUTE,
      "http.response.status_code": "500",
      ...CHECKOUT_ON_WEB_01,
    },
    text: "POST /api/orders failed",
  },
  {
    id: "orders-on-web-02",
    serviceId: CHECKOUT_ID,
    attributes: {
      ...HTTP_ROUTE,
      "http.response.status_code": "200",
      ...CHECKOUT_ON_WEB_02,
    },
    text: "POST /api/orders",
  },
  {
    id: "health-on-web-01",
    serviceId: CHECKOUT_ID,
    attributes: {
      "http.route": "/health",
      "http.request.method": "GET",
      "http.response.status_code": "200",
      ...CHECKOUT_ON_WEB_01,
    },
    text: "GET /health",
  },
  // Charge, and Refund beside it.
  {
    id: "charge",
    serviceId: PAYMENTS_ID,
    attributes: { "rpc.method": "Charge", ...PAYMENTS_ON_WEB_01 },
    text: "Charge took 900 ms",
  },
  {
    id: "refund",
    serviceId: PAYMENTS_ID,
    attributes: { "rpc.method": "Refund", ...PAYMENTS_ON_WEB_01 },
    text: "Refund",
  },
  // Each tenant by its own key, and each key with the other's tenant.
  {
    id: "t-1-by-sdk",
    serviceId: CHECKOUT_ID,
    attributes: { "tenant.id": "t-1", "resource.service.name": "checkout" },
    text: "order for t-1",
  },
  {
    id: "t-2-by-promtail",
    serviceId: LEGACY_ID,
    attributes: { tenant_id: "t-2", job: "legacy" },
    text: "order for t-2",
  },
  {
    id: "t-2-keyed-as-sdk",
    serviceId: CHECKOUT_ID,
    attributes: { "tenant.id": "t-2", "resource.service.name": "checkout" },
    text: "order for t-2",
  },
  {
    id: "t-1-keyed-as-promtail",
    serviceId: LEGACY_ID,
    attributes: { tenant_id: "t-1", job: "checkout" },
    text: "order for t-1",
  },
  // Spooler's own line, and one of its host's that only mentions it.
  {
    id: "spooler-on-web-01",
    serviceId: HOST_AGENT_ID,
    attributes: { name: "Spooler", "resource.host.name": "web-01" },
    text: "The Print Spooler service entered the stopped state.",
  },
  {
    id: "web-01-mentions-spooler",
    serviceId: HOST_AGENT_ID,
    attributes: { "resource.host.name": "web-01" },
    text: "Spooler",
  },
];

const SPANS: Array<Telemetry> = [
  {
    id: "orders-on-web-01",
    serviceId: CHECKOUT_ID,
    attributes: {
      ...HTTP_ROUTE,
      "http.response.status_code": "500",
      ...CHECKOUT_ON_WEB_01,
    },
    text: "POST /api/orders",
  },
  {
    id: "orders-on-web-02",
    serviceId: CHECKOUT_ID,
    attributes: {
      ...HTTP_ROUTE,
      "http.response.status_code": "200",
      ...CHECKOUT_ON_WEB_02,
    },
    text: "POST /api/orders",
  },
  {
    id: "health-on-web-01",
    serviceId: CHECKOUT_ID,
    attributes: {
      "http.route": "/health",
      "http.request.method": "GET",
      "http.response.status_code": "200",
      ...CHECKOUT_ON_WEB_01,
    },
    text: "GET /health",
  },
  {
    id: "charge",
    serviceId: PAYMENTS_ID,
    attributes: { "rpc.method": "Charge", ...PAYMENTS_ON_WEB_01 },
    text: "payments.Charge",
  },
  {
    id: "refund",
    serviceId: PAYMENTS_ID,
    attributes: { "rpc.method": "Refund", ...PAYMENTS_ON_WEB_01 },
    text: "payments.Refund",
  },
  {
    id: "t-1-by-sdk",
    serviceId: CHECKOUT_ID,
    attributes: { "tenant.id": "t-1", "resource.service.name": "checkout" },
    text: "place order",
  },
  {
    id: "t-2-keyed-as-sdk",
    serviceId: CHECKOUT_ID,
    attributes: { "tenant.id": "t-2", "resource.service.name": "checkout" },
    text: "place order",
  },
  {
    id: "t-2-by-legacy",
    serviceId: LEGACY_ID,
    attributes: { tenant_id: "t-2", job: "legacy" },
    text: "place order",
  },
  // A span named Spooler with no such attribute, and one with it.
  {
    id: "named-spooler-on-web-01",
    serviceId: HOST_AGENT_ID,
    attributes: { "resource.host.name": "web-01" },
    text: "Spooler",
  },
  {
    id: "spooler-restart-on-web-01",
    serviceId: HOST_AGENT_ID,
    attributes: { name: "Spooler", "resource.host.name": "web-01" },
    text: "service.restart",
  },
];

function withFixtureId(item: Telemetry): Dictionary<string> {
  return { ...item.attributes, "fixture.id": item.id };
}

function logRow(item: Telemetry, index: number): JSONObject {
  const time: Date = minutesAgo(10);
  const attributes: Dictionary<string> = withFixtureId(item);

  return {
    _id: ObjectID.generateTimeOrdered().toString(),
    createdAt: OneUptimeDate.toClickhouseDateTime(new Date()),
    projectId: PROJECT_ID.toString(),
    primaryEntityId: item.serviceId,
    primaryEntityType: "Service",
    time: OneUptimeDate.toClickhouseDateTime64(time),
    timeUnixNano: String(time.getTime() * 1000000 + index),
    severityText: "Information",
    severityNumber: 9,
    attributes,
    attributeKeys: Object.keys(attributes).sort(),
    entityKeys: [],
    traceId: "",
    spanId: "",
    body: item.text,
    retentionDate,
  };
}

function spanRow(item: Telemetry, index: number): JSONObject {
  const start: Date = minutesAgo(10);
  const startNs: string = String(
    BigInt(start.getTime()) * BigInt(1000000) + BigInt(index),
  );
  const durationNs: number = 5 * 1000000;
  const attributes: Dictionary<string> = withFixtureId(item);

  return {
    _id: ObjectID.generateTimeOrdered().toString(),
    createdAt: OneUptimeDate.toClickhouseDateTime(new Date()),
    projectId: PROJECT_ID.toString(),
    primaryEntityId: item.serviceId,
    primaryEntityType: "Service",
    startTime: OneUptimeDate.toClickhouseDateTime64(start),
    endTime: OneUptimeDate.toClickhouseDateTime64(start),
    startTimeUnixNano: startNs,
    endTimeUnixNano: String(BigInt(startNs) + BigInt(durationNs)),
    durationUnixNano: String(durationNs),
    traceId: `${hex(10559, 8)}${hex(index, 24)}`,
    spanId: hex(index + 1, 16),
    parentSpanId: "",
    attributes,
    attributeKeys: Object.keys(attributes).sort(),
    entityKeys: [],
    statusCode: SpanStatus.Ok,
    name: item.text,
    kind: "SPAN_KIND_SERVER",
    isRootSpan: true,
    retentionDate,
  };
}

async function createTable(
  client: ClickhouseClient,
  clickhouse: ClickhouseDatabase,
  modelType: { new (): AnalyticsBaseModel },
): Promise<void> {
  const model: AnalyticsBaseModel = new modelType();
  const generator: StatementGenerator<AnalyticsBaseModel> =
    new StatementGenerator<AnalyticsBaseModel>({
      modelType: modelType,
      database: clickhouse,
    });
  const columns: Statement = generator.toColumnsCreateStatement(
    model.tableColumns,
  );

  await client.command({
    query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")})`,
    query_params: columns.query_params,
  });
}

/*
 * ------------------------------------------------------------------
 * A check, its verdict, and each series' links.
 * ------------------------------------------------------------------
 */

const MONITOR_ID: ObjectID = new ObjectID(
  "5a670000-0000-4000-8000-000000000201",
);

function promQLStep(expression: string): MonitorStep {
  const filter: CriteriaFilter = {
    checkOn: CheckOn.MetricValue,
    filterType: FilterType.GreaterThan,
    value: 0,
    metricMonitorOptions: {
      metricAlias: PROMQL_METRIC_ALIAS,
      metricAggregationType: EvaluateOverTimeType.AnyValue,
    },
  };

  const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();
  instance.data = {
    id: "breached",
    name: "Breached",
    description: "",
    monitorStatusId: undefined,
    filterCondition: FilterCondition.All,
    filters: [filter],
    incidents: [],
    alerts: [],
    createAlerts: true,
    createIncidents: true,
    isEnabled: true,
  } as unknown as MonitorCriteriaInstance["data"];

  const criteria: MonitorCriteria = new MonitorCriteria();
  criteria.data = { monitorCriteriaInstanceArray: [instance] };

  const step: MonitorStep = new MonitorStep();
  step.data = {
    id: ObjectID.generate().toString(),
    monitorCriteria: criteria,
  } as unknown as MonitorStep["data"];
  step.data!.metricMonitor = {
    queryLanguage: MetricMonitorQueryLanguage.PromQL,
    promQLQuery: expression,
    metricViewConfig: { queryConfigs: [], formulaConfigs: [] },
    rollingTime: RollingTime.Past5Minutes,
  };

  return step;
}

interface SeriesLinks {
  labels: JSONObject;
  logs: TelemetryExplorerDeepLink;
  traces: TelemetryExplorerDeepLink;
  // The same series' links as main wrote them: its labels as keys.
  mainLogs: URLSearchParams;
  mainTraces: URLSearchParams;
}

interface Check {
  rootCause: string;
  series: Array<SeriesLinks>;
}

type EvaluatorLinks = {
  buildLogsExplorerDeepLink: (input: {
    monitor: Monitor;
    ctx: MetricCriteriaContext;
    monitorStep?: MonitorStep | undefined;
    metricResponse?: MetricMonitorResponse | null | undefined;
  }) => TelemetryExplorerDeepLink | null;
  buildTracesExplorerDeepLink: (input: {
    monitor: Monitor;
    ctx: MetricCriteriaContext;
    monitorStep?: MonitorStep | undefined;
    metricResponse?: MetricMonitorResponse | null | undefined;
  }) => TelemetryExplorerDeepLink | null;
};

const Evaluator: EvaluatorLinks =
  MonitorCriteriaEvaluator as unknown as EvaluatorLinks;

function paramsOf(url: string): URLSearchParams {
  return new URLSearchParams(url.split("?")[1] || "");
}

function asParams(params: Dictionary<string>): URLSearchParams {
  const search: URLSearchParams = new URLSearchParams();

  for (const name of Object.keys(params)) {
    search.set(name, params[name] as string);
  }

  return search;
}

// One check of a PromQL monitor, judged, and the links of each series in breach.
async function check(expression: string): Promise<Check> {
  const step: MonitorStep = promQLStep(expression);

  const response: MetricMonitorResponse = await monitorPromQLMetric({
    metricMonitor: step.data!.metricMonitor!,
    monitorId: MONITOR_ID,
    projectId: PROJECT_ID,
    evaluateUntil: NOW,
  });

  const monitor: Monitor = new Monitor();
  monitor._id = MONITOR_ID.toString();
  monitor.projectId = PROJECT_ID;
  monitor.monitorType = MonitorType.Metrics;
  monitor.name = "PromQL";

  const result: ProbeApiIngestResponse =
    await MonitorCriteriaEvaluator.processMonitorStep({
      dataToProcess: response,
      monitorStep: step,
      monitor: monitor,
      probeApiIngestResponse: { monitorId: MONITOR_ID, rootCause: null },
      evaluationSummary: {
        criteriaResults: [],
        events: [],
      } as unknown as MonitorEvaluationSummary,
    });

  expect({
    met: result.criteriaMetId,
    rootCause: Boolean(result.rootCause),
  }).toEqual({ met: "breached", rootCause: true });

  const series: Array<SeriesLinks> = (result.perSeriesMatches || []).map(
    (match: PerSeriesCriteriaMatch): SeriesLinks => {
      const input: {
        monitor: Monitor;
        ctx: MetricCriteriaContext;
        monitorStep: MonitorStep;
        metricResponse: MetricMonitorResponse;
      } = {
        monitor,
        ctx: match.metricContext!,
        monitorStep: step,
        metricResponse: response,
      };

      const logs: TelemetryExplorerDeepLink =
        Evaluator.buildLogsExplorerDeepLink(input)!;
      const traces: TelemetryExplorerDeepLink =
        Evaluator.buildTracesExplorerDeepLink(input)!;

      // Main's scope: the window, and the series' labels as attribute keys.
      const window: { startTime: Date; endTime: Date } = {
        startTime: new Date(paramsOf(logs.url).get("start")!),
        endTime: new Date(paramsOf(logs.url).get("end")!),
      };
      const labelsAsKeys: Dictionary<string> = {};

      for (const label of Object.keys(match.labels)) {
        labelsAsKeys[label] = String(match.labels[label]);
      }

      const mainLogs: CrossSignalQueryParams = toLogsExplorerQueryParams({
        attributes: labelsAsKeys,
        ...window,
      });
      const mainTraces: CrossSignalQueryParams = toTracesExplorerQueryParams({
        attributes: labelsAsKeys,
        ...window,
      });

      return {
        labels: match.labels,
        logs,
        traces,
        mainLogs: asParams(mainLogs.params),
        mainTraces: asParams(mainTraces.params),
      };
    },
  );

  return { rootCause: result.rootCause!, series };
}

let LogsPivot: LogsPivotModule;
let TracesSearch: TracesSearchModule;

// The window a link's explorer reads.
function windowOf(params: URLSearchParams): InBetween<Date> {
  return new InBetween<Date>(
    new Date(params.get("start")!),
    new Date(params.get("end")!),
  );
}

// The logs a link opens, by fixture: its chips, as the logs explorer compiles them.
async function logsOpened(params: URLSearchParams): Promise<Array<string>> {
  const facets: Map<string, Set<string>> = new Map();

  for (const [key, values] of JSON.parse(
    params.get("filters") || "[]",
  ) as Array<[string, Array<string>]>) {
    facets.set(key, new Set(values));
  }

  const compiled: JSONObject = LogsPivot.applyLogsFacetFiltersToQuery(
    {},
    facets,
  ) as unknown as JSONObject;

  const rows: Array<Log> = await LogService.findBy({
    query: {
      ...compiled,
      projectId: PROJECT_ID,
      time: windowOf(params),
    } as never,
    select: { _id: true, attributes: true } as never,
    limit: 1000,
    skip: 0,
    props: { isRoot: true, ignoreHooks: true },
  });

  return rows
    .map((row: Log): string => {
      return String((row.attributes as JSONObject)?.["fixture.id"]);
    })
    .sort();
}

/*
 * The spans a link opens, by fixture: its search, as the traces explorer
 * parses it, and its chips; and what of it is not an attribute filter -
 * a span name typed bare, free text - which these links never write.
 */
async function spansOpened(
  params: URLSearchParams,
): Promise<{ fixtures: Array<string>; notAttributes: JSONObject }> {
  const parsed: ReturnType<TracesSearchModule["parseTraceSearch"]> =
    TracesSearch.parseTraceSearch(params.get("search") || "");

  const chipValues: Record<string, Array<string>> = {};
  const serviceIds: Array<string> = [];

  for (const [facetKey, value] of JSON.parse(
    params.get("filters") || "[]",
  ) as Array<[string, string]>) {
    if (facetKey.startsWith(TracesSearch.ATTRIBUTE_CHIP_PREFIX)) {
      const key: string = facetKey.substring(
        TracesSearch.ATTRIBUTE_CHIP_PREFIX.length,
      );
      chipValues[key] = [...(chipValues[key] || []), value];
    } else if (facetKey === "primaryEntityId") {
      serviceIds.push(value);
    }
  }

  const attributes: Record<string, unknown> =
    TracesSearch.compileTraceAttributeFilters({
      chipValues,
      parsed: parsed.attributeFilters,
      legacyContainsChips: {},
      scope: {},
    }).queryAttributes;

  const rows: Array<Span> = await SpanService.findBy({
    query: {
      projectId: PROJECT_ID,
      startTime: windowOf(params),
      ...(Object.keys(attributes).length > 0 ? { attributes } : {}),
      ...(serviceIds.length > 0 ? { primaryEntityId: serviceIds[0] } : {}),
    } as never,
    select: { _id: true, name: true, attributes: true } as never,
    limit: 1000,
    skip: 0,
    props: { isRoot: true, ignoreHooks: true },
  });

  return {
    fixtures: rows
      .map((row: Span): string => {
        return String((row.attributes as JSONObject)?.["fixture.id"]);
      })
      .sort(),
    notAttributes: {
      fieldFilters: parsed.fieldFilters,
      freeText: parsed.freeText,
    },
  };
}

const services: Array<AnalyticsDatabaseService<AnalyticsBaseModel>> = [
  MetricService as unknown as AnalyticsDatabaseService<AnalyticsBaseModel>,
  LogService as unknown as AnalyticsDatabaseService<AnalyticsBaseModel>,
  SpanService as unknown as AnalyticsDatabaseService<AnalyticsBaseModel>,
];

integration(
  "A PromQL monitor's Open logs and Open traces, against ClickHouse",
  () => {
    let client: ClickhouseClient;
    let original: Array<Record<string, unknown>> = [];

    beforeAll(async (): Promise<void> => {
      const url: URL = new URL(endpoint!);

      if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
        throw new Error(
          "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
        );
      }

      const options: ClickHouseClientConfigOptions = {
        url: `${url.protocol}//${url.host}`,
        username: decodeURIComponent(url.username) || "default",
        password: decodeURIComponent(url.password),
        database: database,
        request_timeout: 60000,
      };

      // connect() creates the database.
      const clickhouse: ClickhouseDatabase = new ClickhouseDatabase(options);
      client = await clickhouse.connect(options);

      await createTable(
        client,
        clickhouse,
        Metric as unknown as { new (): AnalyticsBaseModel },
      );
      await createTable(client, clickhouse, Log);
      await createTable(
        client,
        clickhouse,
        Span as unknown as { new (): AnalyticsBaseModel },
      );

      await client.insert({
        table: `${database}.${new Metric().tableName}`,
        values: fixtureMetrics(),
        format: "JSONEachRow",
      });
      await client.insert({
        table: `${database}.${new Log().tableName}`,
        values: LOGS.map(logRow),
        format: "JSONEachRow",
      });
      await client.insert({
        table: `${database}.${new Span().tableName}`,
        values: SPANS.map(spanRow),
        format: "JSONEachRow",
      });

      original = services.map(
        (
          service: AnalyticsDatabaseService<AnalyticsBaseModel>,
        ): Record<string, unknown> => {
          const kept: Record<string, unknown> = {
            database: service.database,
            databaseClient: service.databaseClient,
            ingestDatabase: service.ingestDatabase,
            ingestDatabaseClient: service.ingestDatabaseClient,
          };

          service.database = clickhouse;
          service.databaseClient = client;
          service.ingestDatabase = clickhouse;
          service.ingestDatabaseClient = client;

          return kept;
        },
      );

      (MetricTypeService.findBy as unknown as jest.Mock).mockResolvedValue(
        METRIC_CATALOG as never,
      );

      // The explorers' modules read the page's address when they load.
      const globals: Record<string, unknown> = globalThis as unknown as Record<
        string,
        unknown
      >;

      globals["window"] = {
        location: { pathname: "/", search: "", hash: "" },
        history: { state: null, replaceState: (): void => {} },
      };

      LogsPivot = await import(
        "../../../../FeatureSet/Dashboard/src/Utils/LogsCrossSignalPivot"
      );
      TracesSearch = await import(
        "../../../../FeatureSet/Dashboard/src/Components/Traces/TracesSearchCompile"
      );

      delete globals["window"];
    });

    afterAll(async (): Promise<void> => {
      services.forEach(
        (
          service: AnalyticsDatabaseService<AnalyticsBaseModel>,
          index: number,
        ): void => {
          const kept: Record<string, unknown> | undefined = original[index];

          if (kept) {
            Object.assign(service, kept);
          }
        },
      );

      if (client) {
        await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
        await client.close();
      }
    });

    test("a resource's attributes and a metric's own: the slow route's logs and spans on its host", async () => {
      const { series, rootCause } = await check(
        "histogram_quantile(0.99, sum by (le, http_route, resource_host_name) (rate(http_server_request_duration_seconds_bucket[5m]))) > 1",
      );

      expect(
        series.map((item: SeriesLinks) => {
          return item.labels;
        }),
      ).toEqual([{ http_route: "/api/orders", resource_host_name: "web-01" }]);

      const [slow] = series;

      expect(await logsOpened(paramsOf(slow!.logs.url))).toEqual([
        "orders-on-web-01",
      ]);
      expect(await spansOpened(paramsOf(slow!.traces.url))).toEqual({
        fixtures: ["orders-on-web-01"],
        notAttributes: { fieldFilters: {}, freeText: "" },
      });
      expect(slow!.logs.scopedBy).toEqual({
        "http.route": "/api/orders",
        "resource.host.name": "web-01",
      });

      // As main wrote them, both found nothing.
      expect(await logsOpened(slow!.mainLogs)).toEqual([]);
      expect((await spansOpened(slow!.mainTraces)).fixtures).toEqual([]);

      // And the root cause says what they are scoped by.
      expect(rootCause).toContain(
        "_(scoped by `http.route` = `/api/orders`, `resource.host.name` = `web-01`)_",
      );
    });

    test("a histogram bucket's le, only a metric's, is left out, and said to be", async () => {
      const { series } = await check(
        'http_server_request_duration_seconds_bucket{resource_host_name="web-01", le="2.5"} > 0',
      );

      expect(series).toHaveLength(1);

      const [bucket] = series;

      expect(await logsOpened(paramsOf(bucket!.logs.url))).toEqual([
        "orders-on-web-01",
      ]);
      expect(
        (await spansOpened(paramsOf(bucket!.traces.url))).fixtures,
      ).toEqual(["orders-on-web-01"]);
      expect(bucket!.labels["le"]).toBe("2.5");
      expect(bucket!.logs.dropped).toEqual(["le"]);
      expect(bucket!.logs.scopedBy).toEqual({
        "http.request.method": "POST",
        "http.response.status_code": "500",
        "http.route": "/api/orders",
        "resource.host.name": "web-01",
        "resource.service.name": "checkout",
      });

      expect(await logsOpened(bucket!.mainLogs)).toEqual([]);
      expect((await spansOpened(bucket!.mainTraces)).fixtures).toEqual([]);
    });

    test("a summary's quantile is left out; the method and its service are kept", async () => {
      const { series } = await check(
        'rpc_server_duration_seconds{quantile="0.99"} > 0.5',
      );

      expect(series).toHaveLength(1);

      const [charge] = series;

      expect(await logsOpened(paramsOf(charge!.logs.url))).toEqual(["charge"]);
      expect(
        (await spansOpened(paramsOf(charge!.traces.url))).fixtures,
      ).toEqual(["charge"]);
      expect(charge!.logs.dropped).toEqual(["quantile"]);
      expect(charge!.logs.scopedBy).toEqual({
        "resource.service.name": "payments",
        "resource.host.name": "web-01",
        "rpc.method": "Charge",
      });

      expect(await logsOpened(charge!.mainLogs)).toEqual([]);
      expect((await spansOpened(charge!.mainTraces)).fixtures).toEqual([]);
    });

    test("a dotted key and an underscored one: each tenant's logs and spans by its own key, job by its own", async () => {
      const { series } = await check(
        "sum by (tenant_id, job) (rate(orders_total[5m])) > 0",
      );

      const byTenant: Dictionary<SeriesLinks> = {};

      for (const item of series) {
        byTenant[String(item.labels["tenant_id"])] = item;
      }

      expect(Object.keys(byTenant).sort()).toEqual(["t-1", "t-2"]);

      expect(await logsOpened(paramsOf(byTenant["t-1"]!.logs.url))).toEqual([
        "t-1-by-sdk",
      ]);
      expect(
        (await spansOpened(paramsOf(byTenant["t-1"]!.traces.url))).fixtures,
      ).toEqual(["t-1-by-sdk"]);
      // The SDK's: tenant.id, and job made from its resource's service.
      expect(byTenant["t-1"]!.logs.scopedBy).toEqual({
        "resource.service.name": "checkout",
        "tenant.id": "t-1",
      });

      expect(await logsOpened(paramsOf(byTenant["t-2"]!.logs.url))).toEqual([
        "t-2-by-promtail",
      ]);
      expect(
        (await spansOpened(paramsOf(byTenant["t-2"]!.traces.url))).fixtures,
      ).toEqual(["t-2-by-legacy"]);
      // The Prometheus sender's: tenant_id, and its own job.
      expect(byTenant["t-2"]!.logs.scopedBy).toEqual({
        job: "legacy",
        tenant_id: "t-2",
      });

      /*
       * As main wrote them: the SDK's series asked for tenant_id and job, and
       * found another sender's line; the Prometheus sender's keys were its
       * labels already, and still are what it is scoped by.
       */
      expect(await logsOpened(byTenant["t-1"]!.mainLogs)).toEqual([
        "t-1-keyed-as-promtail",
      ]);
      expect((await spansOpened(byTenant["t-1"]!.mainTraces)).fixtures).toEqual(
        [],
      );
      expect(await logsOpened(byTenant["t-2"]!.mainLogs)).toEqual([
        "t-2-by-promtail",
      ]);
    });

    test("a name label is the attribute called name, never the span's name", async () => {
      const { series } = await check(
        'max by (name, resource_host_name) (windows_service_status{name="Spooler"}) != 4',
      );

      expect(
        series.map((item: SeriesLinks) => {
          return item.labels;
        }),
      ).toEqual([{ name: "Spooler", resource_host_name: "web-01" }]);

      const [spooler] = series;

      expect(await logsOpened(paramsOf(spooler!.logs.url))).toEqual([
        "spooler-on-web-01",
      ]);
      // Not the span named Spooler: the one that has the attribute.
      expect(await spansOpened(paramsOf(spooler!.traces.url))).toEqual({
        fixtures: ["spooler-restart-on-web-01"],
        notAttributes: { fieldFilters: {}, freeText: "" },
      });

      expect(await logsOpened(spooler!.mainLogs)).toEqual([]);
      expect((await spansOpened(spooler!.mainTraces)).fixtures).toEqual([]);
    });
  },
);

/*
 * The App Test workflow provides the server. Without one this suite reads
 * nothing, so CI says so rather than passing it unread.
 */
describe("PromQL incident links ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
