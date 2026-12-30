/*
 * The public dashboard as it ships (App/FeatureSet/PublicDashboard/src/
 * Index.tsx), served with its own index.ejs by server.js, with only the
 * public dashboard API answered here - imported first, so every request the
 * app makes through its own API client, the widgets' reads included, is
 * answered from Boards.js. Steered by the query string (Boards.js
 * readOptions).
 *
 * Every request the fixture does not answer is recorded on
 * window.__dashboardWidgetSizesFixture (unexpected - the suite fails on any).
 */
import API from "../../../App/FeatureSet/PublicDashboard/src/Utils/API";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import JSONFunctions from "Common/Types/JSONFunctions";
import {
  aggregateAnswer,
  resourceListAnswer,
} from "../../PublicDashboardTheme/Fixture/Data";
import {
  DASHBOARD_ID,
  METRIC_TYPES,
  WIDGETS,
  buildConfig,
  promQLSeries,
  promQLTable,
  readOptions,
  withFigure,
} from "./Boards";

const record = {
  unexpected: [],
};

window.__dashboardWidgetSizesFixture = record;

const API_PREFIX = "/public-dashboard-api";

const params = new URLSearchParams(window.location.search);
const options = { ...readOptions(params), isPublic: true };

const DASHBOARD = {
  _id: DASHBOARD_ID,
  name: "Operations wall",
  isPublicDashboard: true,
  enableMasterPassword: false,
  pageTitle: "Operations wall",
  pageDescription: "Every widget at its smallest",
  description: "Every widget at its smallest",
  faviconFileId: null,
  logoFileId: null,
  theme: params.get("theme") === "dark" ? "Dark" : "Light",
};

const answer = (route, resource, body) => {
  switch (route) {
    case "metadata":
      return DASHBOARD;
    case "view-config":
      return {
        ...DASHBOARD,
        dashboardViewConfig: JSONFunctions.serialize(buildConfig(options)),
      };
    case "metric-types":
      return {
        metricTypes: METRIC_TYPES.map(([name, unit]) => {
          return { name, unit };
        }),
      };
    case "metrics-aggregate":
      return {
        data: withFigure(
          aggregateAnswer(body, options.isEmpty, 100).body.data,
          options,
        ),
      };
    case "resource-list":
      return resourceListAnswer(resource, body, options.isEmpty).body;
    case "promql-query":
      return {
        result:
          body.componentId === WIDGETS.dataSourceTable
            ? promQLTable(Date.now())
            : promQLSeries(Date.now(), options),
      };
    default:
      return null;
  }
};

API.fetch = async (request) => {
  const url = new URL(request.url.toString());
  // /<route>/<dashboardId>[/<resource>]
  const [, route, dashboardId, resource] = url.pathname
    .slice(API_PREFIX.length)
    .split("/");
  const body =
    url.pathname.startsWith(API_PREFIX) && dashboardId === DASHBOARD_ID
      ? answer(route, resource, request.data)
      : null;

  if (body) {
    return new HTTPResponse(200, JSON.parse(JSON.stringify(body)), {});
  }

  record.unexpected.push(`${request.method} ${url.pathname}`);

  return new HTTPErrorResponse(
    404,
    { message: `The fixture does not answer ${url.pathname}` },
    {},
  );
};
