/*
 * The public dashboard as it ships (App/FeatureSet/PublicDashboard/src/
 * Index.tsx), served with its own index.ejs by server.js, with only the
 * public dashboard API answered here - imported first, so every request the
 * app makes through its own API client, the widget's read included, is
 * answered from the same stores as inside OneUptime (Sites.js).
 *
 * A site is answered with what the public route sends of one
 * (rust/crates/ou-domain-platform/src/public_dashboard_lists/policies.rs,
 * "NetworkMap"): its name, type, place and status, and nothing else.
 *
 * Every read of the sites is recorded on window.__networkMapFixture (lists),
 * and everything the fixture does not model (unexpected - the suite fails on
 * any).
 */
import API from "../../../App/FeatureSet/PublicDashboard/src/Utils/API";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import JSONFunctions from "Common/Types/JSONFunctions";
import { DASHBOARD_ID, DASHBOARD_NAME, boardConfig } from "./Board";
import { estateOf, siteRows } from "./Sites";

const params = new URLSearchParams(window.location.search);
const estate = estateOf(params.get("sites"));
const isSmallBoard = params.get("board") === "small";

const record = { lists: [], posts: [], unexpected: [] };

window.__networkMapFixture = record;

const API_PREFIX = "/public-dashboard-api";

const siteOf = (row) => {
  const status = row.currentMonitorStatus;

  return {
    ...row,
    currentMonitorStatus: status
      ? {
          name: status.name,
          color: { _type: "Color", value: status.color },
          priority: status.priority,
          isOperationalState: status.isOperationalState,
          isOfflineState: status.isOfflineState,
        }
      : null,
  };
};

const answer = (route, rest) => {
  switch (route) {
    case "metadata":
      return {
        _id: DASHBOARD_ID,
        name: DASHBOARD_NAME,
        isPublicDashboard: true,
        enableMasterPassword: false,
        pageTitle: DASHBOARD_NAME,
        pageDescription: "Every store on one map",
        description: "Every store on one map",
        faviconFileId: null,
        logoFileId: null,
        theme: "Light",
      };
    case "view-config":
      return {
        _id: DASHBOARD_ID,
        name: DASHBOARD_NAME,
        pageTitle: DASHBOARD_NAME,
        pageDescription: "Every store on one map",
        dashboardViewConfig: JSONFunctions.serialize(boardConfig(isSmallBoard)),
      };
    case "resource-list": {
      if (rest[0] !== "network-site") {
        return null;
      }

      const data = siteRows(estate).map(siteOf);

      record.lists.push({ select: {} });
      return { data, count: data.length, skip: 0, limit: data.length };
    }
    case "metric-types":
      return { metricTypes: [] };
    default:
      return null;
  }
};

API.fetch = async (options) => {
  const { pathname } = new URL(options.url.toString());
  // /<route>/<dashboardId>[/<resource>]
  const [, route, dashboardId, ...rest] = pathname
    .slice(API_PREFIX.length)
    .split("/");
  const body =
    pathname.startsWith(`${API_PREFIX}/`) && dashboardId === DASHBOARD_ID
      ? answer(route, rest)
      : null;

  if (body) {
    return new HTTPResponse(200, JSON.parse(JSON.stringify(body)), {});
  }

  record.unexpected.push(`${options.method} ${pathname}`);

  return new HTTPErrorResponse(
    404,
    { message: `The fixture does not answer ${pathname}` },
    {},
  );
};
