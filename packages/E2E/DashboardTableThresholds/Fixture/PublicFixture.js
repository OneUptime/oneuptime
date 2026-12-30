/*
 * The public dashboard as it ships (App/FeatureSet/PublicDashboard/src/
 * Index.tsx), served with its own index.ejs by server.js, with only the
 * public dashboard API answered here - imported first, so every request the
 * app makes through its own API client, the tables' metric reads included,
 * is answered from Boards.js, NEWEST bucket first, as the public metrics
 * route answers it.
 *
 * The second dashboard (PortsBoard.js) and the third (EmptyQueriesBoard.js)
 * are answered by the server's rules: a widget's query by the widget's id,
 * without the columns it hides, and the status of the one monitor a widget
 * follows. Why a query came back empty is not answered: no page may ask it.
 *
 * ?publicTheme=Dark serves the dashboard with its Dark theme;
 * ?monitor=down|up|unread is the status of that monitor.
 *
 * Everything the page asks for is recorded on
 * window.__dashboardTableThresholdsFixture: every metric read (aggregates),
 * every query of a widget with the sort it asks for (queries), every request
 * (requests) and every request the fixture does not answer (unexpected - the
 * suite fails on any). setMonitor() on it changes the monitor's status for
 * the reads that follow.
 */
import API from "../../../App/FeatureSet/PublicDashboard/src/Utils/API";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import JSONFunctions from "Common/Types/JSONFunctions";
import {
  CPU_OVER_TIME,
  DASHBOARD_ID,
  HOSTS,
  METRIC_TYPES,
  buildConfig,
  pointsFor,
} from "./Boards";
import {
  EMPTY_QUERIES_DASHBOARD_ID,
  EMPTY_QUERIES_METRIC_NAMES,
  buildPublicEmptyQueriesConfig,
  publicEmptyQueriesAnswer,
} from "./EmptyQueriesBoard";
import {
  MONITOR_ID,
  PORTS_DASHBOARD_ID,
  PORT_METRIC_TYPES,
  buildPortsConfig,
  buildPublicPortsConfig,
  followedMonitorStatus,
  portPointsFor,
  publicPortsQueryAnswer,
} from "./PortsBoard";

const BOARDS = [
  {
    id: DASHBOARD_ID,
    name: "Fleet health",
    description: "CPU, memory and disk, per host",
    buildConfig: buildConfig,
    metricTypes: METRIC_TYPES,
    pointsFor: pointsFor,
  },
  {
    id: PORTS_DASHBOARD_ID,
    name: "Firewall ports",
    description: "Every interface, in a word where a number says little",
    buildConfig: buildPublicPortsConfig,
    metricTypes: PORT_METRIC_TYPES,
    pointsFor: portPointsFor,
    queryAnswer: publicPortsQueryAnswer,
  },
  {
    id: EMPTY_QUERIES_DASHBOARD_ID,
    name: "Checkout",
    description: "Orders and payments, by service",
    buildConfig: buildPublicEmptyQueriesConfig,
    metricTypes: EMPTY_QUERIES_METRIC_NAMES.map((name) => {
      return [name, ""];
    }),
    queryAnswer: publicEmptyQueriesAnswer,
  },
];

// The dashboard that the page opens, by its address.
const BOARD =
  BOARDS.find((candidate) => {
    return window.location.pathname.toLowerCase().includes(candidate.id);
  }) || BOARDS[0];

let monitorState =
  new URLSearchParams(window.location.search).get("monitor") || "down";

const record = {
  aggregates: [],
  queries: [],
  requests: [],
  setMonitor: (state) => {
    monitorState = state;
  },
  unexpected: [],
  // What the metric reads are answered with, for the suite to work out each cell.
  readings: { hosts: HOSTS, cpuOverTime: CPU_OVER_TIME },
};

window.__dashboardTableThresholdsFixture = record;

const API_PREFIX = "/public-dashboard-api";

const theme =
  new URLSearchParams(window.location.search).get("publicTheme") === "Dark"
    ? "Dark"
    : "Light";

const timestampOf = (value) => {
  if (!value) {
    return null;
  }

  if (typeof value === "object" && value.value) {
    return new Date(value.value).getTime();
  }

  return new Date(value).getTime();
};

// A list a widget asks for: here only the status of the monitor it follows.
const answerList = (resourceType, body) => {
  const component = buildPortsConfig().components.find((candidate) => {
    return String(candidate.componentId) === String(body["componentId"]);
  });

  if (
    BOARD.id !== PORTS_DASHBOARD_ID ||
    resourceType !== "monitor-status" ||
    component?.arguments.statusMonitorId !== MONITOR_ID
  ) {
    return null;
  }

  if (monitorState === "unread") {
    return { status: 500, body: { message: "The list could not be read." } };
  }

  // The status alone: not even which monitor has it.
  const status = followedMonitorStatus(monitorState);
  const data = status
    ? [
        {
          currentMonitorStatus: {
            name: status.name,
            color: { _type: "Color", value: status.color },
          },
        },
      ]
    : [];

  return {
    status: 200,
    body: { data, count: data.length, skip: 0, limit: 1 },
  };
};

const answer = (route, dashboardId, body, resourceType) => {
  if (String(dashboardId || "").toLowerCase() !== BOARD.id) {
    return { status: 404, body: { message: "Dashboard not found" } };
  }

  switch (route) {
    case "metadata":
      return {
        status: 200,
        body: {
          _id: BOARD.id,
          name: BOARD.name,
          isPublicDashboard: true,
          enableMasterPassword: false,
          pageTitle: BOARD.name,
          pageDescription: BOARD.description,
          description: BOARD.description,
          faviconFileId: null,
          logoFileId: null,
          theme: theme,
        },
      };
    case "view-config":
      return {
        status: 200,
        body: {
          _id: BOARD.id,
          name: BOARD.name,
          pageTitle: BOARD.name,
          pageDescription: BOARD.description,
          dashboardViewConfig: JSONFunctions.serialize(BOARD.buildConfig()),
        },
      };
    case "metric-types":
      return {
        status: 200,
        body: {
          metricTypes: BOARD.metricTypes.map(([name, unit]) => {
            return { name, unit };
          }),
        },
      };
    case "metrics-aggregate": {
      const aggregateBy = (body && body["aggregateBy"]) || {};
      const start = timestampOf(aggregateBy["startTimestamp"]);
      const end = timestampOf(aggregateBy["endTimestamp"]);
      const metricName =
        (aggregateBy["query"] && aggregateBy["query"]["name"]) ||
        "unknown.metric";
      const points = BOARD.pointsFor({
        start: start || Date.now() - 60 * 60 * 1000,
        end: end || Date.now(),
        metricName,
        groupByAttributeKeys: aggregateBy["groupByAttributeKeys"],
      });

      record.aggregates.push({
        start,
        end,
        metricName,
        groupByAttributeKeys: aggregateBy["groupByAttributeKeys"] || [],
        count: points.length,
      });

      // Newest first, as the metrics API answers.
      return {
        status: 200,
        body: {
          data: points
            .slice()
            .reverse()
            .map((point) => {
              return {
                timestamp: {
                  _type: "DateTime",
                  value: new Date(point.time).toISOString(),
                },
                value: point.value,
                ...(point.attributes ? { attributes: point.attributes } : {}),
              };
            }),
        },
      };
    }
    case "promql-query": {
      const result = BOARD.queryAnswer
        ? BOARD.queryAnswer({
            componentId: String(body["componentId"]),
            sort: body["widgetSort"],
            now: Date.now(),
          })
        : null;

      if (!result) {
        return null;
      }

      record.queries.push({
        componentId: String(body["componentId"]),
        sort: body["widgetSort"] || null,
      });

      return { status: 200, body: { result } };
    }
    case "resource-list":
      return answerList(resourceType, body || {});
    default:
      return null;
  }
};

API.fetch = async (options) => {
  const url = new URL(options.url.toString());
  const apiPath = url.pathname.startsWith(API_PREFIX)
    ? url.pathname.slice(API_PREFIX.length)
    : url.pathname;

  record.requests.push(`${options.method} ${apiPath}`);

  // /<route>/<dashboardId>, a list with its resource after it
  const [, route, dashboardId, resourceType] = apiPath.split("/");
  const result = url.pathname.startsWith(API_PREFIX)
    ? answer(route, dashboardId, options.data, resourceType)
    : null;

  if (result) {
    const body = JSON.parse(JSON.stringify(result.body));

    if (result.status === 200) {
      return new HTTPResponse(200, body, {});
    }

    return new HTTPErrorResponse(result.status, body, {});
  }

  record.unexpected.push(`${options.method} ${url.pathname}`);

  return new HTTPErrorResponse(
    404,
    { message: `The fixture does not answer ${url.pathname}` },
    {},
  );
};
