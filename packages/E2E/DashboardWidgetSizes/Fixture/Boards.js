/*
 * The boards of the widget sizes suite (issue #22008), shared by the
 * dashboard inside OneUptime (AppFixture.js) and the public one
 * (PublicFixture.js): one widget of each kind whose smallest size was
 * lowered, and of the kinds that were small already, each with data.
 *
 *   minimum   every widget at the smallest its kind can be made
 *             (Types/Dashboard/DashboardWidgetMinimumSize), packed in rows
 *   saved     three charts and lists as a dashboard saved before the
 *             minimums were lowered stored them: 6x3 minimums of their own
 *   rows      a dashboard of the usual sizes, for the row height
 *
 * `titles=long` gives every widget a long title and the charts long series
 * names; `rows=compact` saves the board with compact rows; `data=empty`
 * answers every widget with nothing, `data=setup` leaves the widgets that
 * are set up first as they are added, and `data=removed` has each widget that
 * can follow a variable follow one the board no longer has. `figure=54.9` has
 * every metric read that number, and `variables=1` gives the board that many
 * variables.
 */
import ObjectID from "Common/Types/ObjectID";
import { DashboardRowHeight } from "Common/Types/Dashboard/DashboardRowHeight";
import { DashboardVariableType } from "Common/Types/Dashboard/DashboardVariable";
import { PROJECT_METRICS_DATA_SOURCE_ID } from "Common/Types/DataSource/ProjectMetricsDataSource";
import { SloWidgetDisplayType } from "Common/Types/Dashboard/DashboardComponents/DashboardSloComponent";
import DashboardAlertListComponentUtil from "Common/Utils/Dashboard/Components/DashboardAlertListComponent";
import DashboardChartComponentUtil from "Common/Utils/Dashboard/Components/DashboardChartComponent";
import DashboardClockComponentUtil from "Common/Utils/Dashboard/Components/DashboardClockComponent";
import DashboardDataSourceChartComponentUtil from "Common/Utils/Dashboard/Components/DashboardDataSourceChartComponent";
import DashboardDataSourceTableComponentUtil from "Common/Utils/Dashboard/Components/DashboardDataSourceTableComponent";
import DashboardGaugeComponentUtil from "Common/Utils/Dashboard/Components/DashboardGaugeComponent";
import DashboardHostListComponentUtil from "Common/Utils/Dashboard/Components/DashboardHostListComponent";
import DashboardIncidentListComponentUtil from "Common/Utils/Dashboard/Components/DashboardIncidentListComponent";
import DashboardKubernetesPodListComponentUtil from "Common/Utils/Dashboard/Components/DashboardKubernetesPodListComponent";
import DashboardLogChartComponentUtil from "Common/Utils/Dashboard/Components/DashboardLogChartComponent";
import DashboardLogStreamComponentUtil from "Common/Utils/Dashboard/Components/DashboardLogStreamComponent";
import DashboardMonitorListComponentUtil from "Common/Utils/Dashboard/Components/DashboardMonitorListComponent";
import DashboardNetworkMapComponentUtil from "Common/Utils/Dashboard/Components/DashboardNetworkMapComponent";
import DashboardSecurityEventsFlowComponentUtil from "Common/Utils/Dashboard/Components/DashboardSecurityEventsFlowComponent";
import DashboardSecurityEventsListComponentUtil from "Common/Utils/Dashboard/Components/DashboardSecurityEventsListComponent";
import DashboardSloComponentUtil from "Common/Utils/Dashboard/Components/DashboardSloComponent";
import DashboardSloListComponentUtil from "Common/Utils/Dashboard/Components/DashboardSloListComponent";
import DashboardTableComponentUtil from "Common/Utils/Dashboard/Components/DashboardTableComponent";
import DashboardTextComponentUtil from "Common/Utils/Dashboard/Components/DashboardTextComponent";
import DashboardTraceChartComponentUtil from "Common/Utils/Dashboard/Components/DashboardTraceChartComponent";
import DashboardTraceListComponentUtil from "Common/Utils/Dashboard/Components/DashboardTraceListComponent";
import DashboardTraceTableComponentUtil from "Common/Utils/Dashboard/Components/DashboardTraceTableComponent";
import DashboardValueComponentUtil from "Common/Utils/Dashboard/Components/DashboardValueComponent";

export const PROJECT_ID = "10000000-0000-4000-8000-000000022008";
export const DASHBOARD_ID = "db000000-0000-4000-8000-000000022008";
export const SLO_ID = "ab000000-0000-4000-8000-000000000001";

const COLUMNS = 12;

const LONG = "of the checkout service in every region we deploy to";

const metricQuery = (metricName, groupBy) => {
  return {
    metricAliasData: { metricVariable: "a" },
    metricQueryData: {
      filterData: { metricName, aggegationType: "Avg" },
      ...(groupBy ? { groupByAttributeKeys: [groupBy] } : {}),
    },
  };
};

const promQL = (query) => {
  return {
    id: "da000000-0000-4000-8000-0000000000a1",
    dataSourceId: PROJECT_METRICS_DATA_SOURCE_ID,
    query,
  };
};

// A list that follows a label variable the board no longer has.
const REMOVED_LABEL_VARIABLE = { labelVariableId: "removed-variable" };

/*
 * Every kind on the board, in the order it is placed. `title` is the
 * argument the kind keeps its title in, `args` the settings it needs to
 * draw something, `removed` the ones that follow a removed variable, and
 * `isPublic` whether a public dashboard draws it.
 */
const KINDS = [
  {
    key: "chart",
    util: DashboardChartComponentUtil,
    title: ["chartTitle", "CPU by service"],
    args: {
      metricQueryConfig: metricQuery("system.cpu.utilization", "service.name"),
    },
    isPublic: true,
  },
  {
    key: "dataSourceChart",
    util: DashboardDataSourceChartComponentUtil,
    title: ["chartTitle", "Request rate"],
    args: {
      queries: [promQL("sum by (service) (rate(http_requests_total[5m]))")],
    },
    isPublic: true,
  },
  {
    key: "logChart",
    util: DashboardLogChartComponentUtil,
    title: ["title", "Logs by severity"],
    args: {},
  },
  {
    key: "traceChart",
    util: DashboardTraceChartComponentUtil,
    title: ["title", "Span latency"],
    args: { metric: "p95", groupByAttribute: "service.name" },
  },
  {
    key: "table",
    util: DashboardTableComponentUtil,
    title: ["tableTitle", "Requests by service"],
    args: {
      columns: [
        {
          id: "requests",
          variable: "a",
          header: "Requests",
          kind: "Metric",
          metricName: "http.server.requests",
          aggregation: "Sum",
        },
      ],
      groupByAttributes: [{ key: "service.name", header: "Service" }],
    },
    isPublic: true,
  },
  {
    key: "dataSourceTable",
    util: DashboardDataSourceTableComponentUtil,
    title: ["tableTitle", "Slowest endpoints"],
    args: { query: promQL("topk(10, http_request_duration_seconds)") },
    isPublic: true,
  },
  {
    key: "traceTable",
    util: DashboardTraceTableComponentUtil,
    title: ["title", "Operations"],
    args: {},
  },
  {
    key: "networkMap",
    util: DashboardNetworkMapComponentUtil,
    title: ["title", "Sites"],
    args: {},
    isPublic: true,
  },
  {
    key: "incidentList",
    util: DashboardIncidentListComponentUtil,
    title: ["title", "Open incidents"],
    args: {},
    isPublic: true,
  },
  {
    key: "alertList",
    util: DashboardAlertListComponentUtil,
    title: ["title", "Active alerts"],
    args: {},
    isPublic: true,
  },
  {
    key: "monitorList",
    util: DashboardMonitorListComponentUtil,
    title: ["title", "Monitors"],
    args: {},
    removed: REMOVED_LABEL_VARIABLE,
    isPublic: true,
  },
  {
    key: "sloList",
    util: DashboardSloListComponentUtil,
    title: ["title", "SLOs"],
    args: {},
    removed: REMOVED_LABEL_VARIABLE,
    isPublic: true,
  },
  {
    key: "podList",
    util: DashboardKubernetesPodListComponentUtil,
    title: ["title", "Pods"],
    args: {},
    isPublic: true,
  },
  {
    key: "hostList",
    util: DashboardHostListComponentUtil,
    title: ["title", "Hosts"],
    args: {},
    isPublic: true,
  },
  {
    key: "logStream",
    util: DashboardLogStreamComponentUtil,
    title: ["title", "Checkout logs"],
    args: {},
    isPublic: true,
  },
  {
    key: "traceList",
    util: DashboardTraceListComponentUtil,
    title: ["title", "Slow requests"],
    args: {},
    isPublic: true,
  },
  {
    key: "monitorHoneycomb",
    util: DashboardMonitorListComponentUtil,
    title: ["title", "Monitors at a glance"],
    args: { viewMode: "honeycomb" },
    removed: REMOVED_LABEL_VARIABLE,
    isPublic: true,
  },
  {
    key: "securityEventsList",
    util: DashboardSecurityEventsListComponentUtil,
    title: ["title", "Security events"],
    args: {},
  },
  {
    key: "securityEventsFlow",
    util: DashboardSecurityEventsFlowComponentUtil,
    title: ["title", "Event flow"],
    args: {},
  },
  {
    key: "gauge",
    util: DashboardGaugeComponentUtil,
    title: ["gaugeTitle", "Memory"],
    args: {
      metricQueryConfig: metricQuery("system.memory.utilization"),
      minValue: 0,
      maxValue: 100,
    },
    isPublic: true,
  },
  {
    key: "slo",
    util: DashboardSloComponentUtil,
    title: ["widgetTitle", "Checkout SLO"],
    args: {
      serviceLevelObjectiveId: SLO_ID,
      displayType: SloWidgetDisplayType.Tile,
    },
    removed: {
      serviceLevelObjectiveId: undefined,
      serviceLevelObjectiveVariableId: "removed-variable",
    },
    isPublic: true,
  },
  {
    key: "clock",
    util: DashboardClockComponentUtil,
    title: ["title", "Berlin"],
    args: { timezone: "Europe/Berlin" },
    isPublic: true,
  },
  {
    key: "value",
    util: DashboardValueComponentUtil,
    title: ["title", "Errors"],
    args: { metricQueryConfig: metricQuery("log.errors.count") },
    isPublic: true,
  },
  {
    key: "text",
    util: DashboardTextComponentUtil,
    title: ["text", "Checkout"],
    args: { isBold: true },
    isPublic: true,
  },
];

export const WIDGETS = Object.fromEntries(
  KINDS.map((kind, index) => {
    return [
      kind.key,
      `c0000000-0000-4000-8000-${String(index + 1).padStart(12, "0")}`,
    ];
  }),
);

// The widgets a public dashboard draws.
export const PUBLIC_WIDGET_KEYS = KINDS.filter((kind) => {
  return kind.isPublic;
}).map((kind) => {
  return kind.key;
});

const buildWidget = (kind, options) => {
  const component = kind.util.getDefaultComponent();
  const [titleKey, title] = kind.title;

  component.componentId = new ObjectID(WIDGETS[kind.key]);
  component.arguments = {
    ...component.arguments,
    ...(options.isSetup ? {} : kind.args),
    ...(options.hasRemovedVariables ? kind.removed : {}),
    ...(options.isSetup
      ? {}
      : { [titleKey]: options.hasLongTitles ? `${title} ${LONG}` : title }),
  };

  return component;
};

// Left to right, on to the next line where a widget no longer fits.
const pack = (components) => {
  let left = 0;
  let top = 0;
  let lineHeight = 0;

  for (const component of components) {
    if (left + component.widthInDashboardUnits > COLUMNS) {
      left = 0;
      top += lineHeight;
      lineHeight = 0;
    }

    component.leftInDashboardUnits = left;
    component.topInDashboardUnits = top;
    left += component.widthInDashboardUnits;
    lineHeight = Math.max(lineHeight, component.heightInDashboardUnits);
  }

  return components;
};

const find = (key) => {
  return KINDS.find((kind) => {
    return kind.key === key;
  });
};

const BOARDS = {
  minimum: (options) => {
    return KINDS.map((kind) => {
      const component = buildWidget(kind, options);

      component.widthInDashboardUnits = component.minWidthInDashboardUnits;
      component.heightInDashboardUnits = component.minHeightInDashboardUnits;

      return component;
    });
  },
  // As narrow as each can be made, with height to spare.
  narrow: (options) => {
    return KINDS.map((kind) => {
      const component = buildWidget(kind, options);

      component.widthInDashboardUnits = component.minWidthInDashboardUnits;
      component.heightInDashboardUnits = 4;

      return component;
    });
  },
  saved: (options) => {
    return ["chart", "incidentList", "table"].map((key) => {
      const component = buildWidget(find(key), options);

      component.widthInDashboardUnits = 6;
      component.heightInDashboardUnits = 3;
      component.minWidthInDashboardUnits = 6;
      component.minHeightInDashboardUnits = 3;

      return component;
    });
  },
  rows: (options) => {
    return [
      "value",
      "gauge",
      "chart",
      "table",
      "incidentList",
      "monitorList",
    ].map((key) => {
      return buildWidget(find(key), options);
    });
  },
};

/*
 * The dashboard's config as the server stores it: the widgets of one board,
 * a public one without the widgets it does not draw.
 */
// A variable as a dashboard's template has one: a name and a picked value.
const buildVariable = (index) => {
  const label = ["Service", "Region", "Customer"][index % 3];

  return {
    id: `variable-${index}`,
    name: `variable_${index}`,
    label,
    type: DashboardVariableType.CustomList,
    customListValues: "checkout,payments",
    selectedValue: "checkout",
  };
};

export const buildConfig = (options) => {
  const components = (BOARDS[options.board] || BOARDS.minimum)(options);

  return {
    _type: "DashboardViewConfig",
    components: pack(
      options.isPublic
        ? components.filter((component) => {
            return PUBLIC_WIDGET_KEYS.some((key) => {
              return WIDGETS[key] === component.componentId.toString();
            });
          })
        : components,
    ),
    heightInDashboardUnits: 60,
    ...(options.isCompact ? { rowHeight: DashboardRowHeight.Compact } : {}),
    ...(options.variables
      ? {
          variables: Array.from({ length: options.variables }, (_, index) => {
            return buildVariable(index);
          }),
        }
      : {}),
  };
};

// What the fixture's address says of the board.
export const readOptions = (params) => {
  return {
    board: params.get("board") || "minimum",
    hasLongTitles: params.get("titles") === "long",
    isCompact: params.get("rows") === "compact",
    isEmpty: params.get("data") === "empty",
    isSetup: params.get("data") === "setup",
    hasRemovedVariables: params.get("data") === "removed",
    // What every metric reads, for a number of a certain length.
    figure: params.has("figure") ? Number(params.get("figure")) : null,
    variables: Number(params.get("variables") || 0),
  };
};

// A metric's answer with every point at the figure asked for, if one is.
export const withFigure = (points, options) => {
  return options.figure === null
    ? points
    : points.map((point) => {
        return { ...point, value: options.figure };
      });
};

// The metrics the widgets read, with their units.
export const METRIC_TYPES = [
  ["system.cpu.utilization", "%"],
  ["system.memory.utilization", "%"],
  ["http.server.requests", ""],
  ["log.errors.count", ""],
];

const MINUTE = 60 * 1000;

const SERVICES = ["checkout", "payments", "search"];

// A smooth, repeatable curve: index -> 0..1.
const wave = (index, phase) => {
  return (
    0.5 +
    0.32 * Math.sin(index / 6 + phase) +
    0.12 * Math.sin(index / 2.3 + phase * 1.7)
  );
};

const seriesName = (service, options) => {
  return options.hasLongTitles ? `${service}-service-eu-central-1` : service;
};

// The PromQL chart's answer: one series for each service.
export const promQLSeries = (now, options) => {
  const data = [];

  SERVICES.forEach((service, serviceIndex) => {
    for (let index = 0; index < 60; index++) {
      data.push({
        timestamp: new Date(now - (60 - index) * MINUTE).toISOString(),
        value: Math.round(wave(index, serviceIndex * 1.4) * 900) / 10,
        attributes: { service: seriesName(service, options) },
      });
    }
  });

  return { data };
};

// The PromQL table's answer, as the server shapes an instant vector.
export const promQLTable = (now) => {
  return {
    columns: [
      { key: "timestamp", title: "timestamp", type: "Date" },
      { key: "route", title: "route", type: "Text" },
      { key: "service", title: "service", type: "Text" },
      { key: "value", title: "value", type: "Number" },
    ],
    rows: [
      "/api/checkout",
      "/api/pay",
      "/api/search",
      "/api/cart",
      "/login",
    ].map((route, index) => {
      return {
        timestamp: new Date(now).toISOString(),
        route,
        service: SERVICES[index % SERVICES.length],
        value: Math.round(wave(index * 3, 0.6) * 10000) / 10000,
      };
    }),
  };
};

// The log chart's histogram: a count a minute for each severity.
export const logBuckets = (now) => {
  const data = [];

  ["Information", "Warning", "Error"].forEach((severity, severityIndex) => {
    for (let index = 0; index < 60; index++) {
      data.push({
        time: new Date(now - (60 - index) * MINUTE).toISOString(),
        severity,
        count: Math.round(
          wave(index, severityIndex) * [120, 30, 12][severityIndex],
        ),
      });
    }
  });

  return { buckets: data };
};

// The trace chart's series: a p95 a minute for each service.
export const traceSeries = (now, options) => {
  const data = [];

  SERVICES.forEach((service, serviceIndex) => {
    for (let index = 0; index < 60; index++) {
      data.push({
        time: new Date(now - (60 - index) * MINUTE).toISOString(),
        value: Math.round(wave(index, serviceIndex * 1.4) * 420),
        groupValues: { "service.name": seriesName(service, options) },
      });
    }
  });

  return { data };
};

// The trace table's groups.
export const traceGroups = () => {
  return {
    data: [
      ["GET /cart", 1200, 4, 35],
      ["POST /pay", 300, 41, 220],
      ["GET /search", 900, 0, 80],
      ["POST /login", 450, 12, 150],
    ].map(([name, count, errorCount, avg]) => {
      return {
        groupValues: { name },
        count,
        errorCount,
        avgDurationMs: avg,
        p50DurationMs: avg * 0.8,
        p90DurationMs: avg * 1.6,
        p95DurationMs: avg * 2,
        p99DurationMs: avg * 3,
        minDurationMs: avg / 10,
        maxDurationMs: avg * 5,
      };
    }),
  };
};

export const securityEvents = (now) => {
  return [
    [60, "High", 4, "Authentication", "Failed login for root", "bastion-1"],
    [45, "Low", 2, "Network Activity", "Port scan blocked", "edge-2"],
    [30, "Critical", 5, "Authentication", "Brute force detected", "bastion-1"],
    [15, "Informational", 1, "File System Activity", "Config read", "app-3"],
  ].map(([minutesAgo, severityName, severityId, className, message, host]) => {
    return {
      time: new Date(now - minutesAgo * MINUTE),
      severityName,
      severityId,
      className,
      message,
      principalHost: host,
      targetHost: "vault-1",
      vendorName: "Falco",
    };
  });
};
