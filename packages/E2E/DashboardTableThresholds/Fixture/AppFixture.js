/*
 * The dashboard inside OneUptime, as a signed-in member opens it: the real
 * view layout (Pages/Dashboards/View/Layout) around the real Dashboard page
 * (Pages/Dashboards/View/Index -> Components/Dashboard/DashboardView), with
 * only the data boundary replaced: ModelAPI, AnalyticsModelAPI and API. The
 * dashboard is the one the address names (BOARDS); /metrics/promql is the
 * Metrics page's PromQL tab, on the third one's metrics.
 *
 * Every metric read is answered NEWEST bucket first, as the metrics API
 * answers it (Boards.js). A save (Save Changes) is kept for the tab
 * (sessionStorage), so a reload opens what was saved. Steered by the query
 * string, read before the app starts:
 *
 *   - lang=de|fa|ar   the Dashboard's German, Persian or Arabic words (the
 *                     two read right to left)
 *   - theme=dark   (read by server.js) the dark theme
 *   - monitor=down|up|unread   the status of the monitor that widgets of the
 *                  second dashboard follow (PortsBoard.js), or a read of it
 *                  that fails
 *
 * Everything the page asks for is recorded on
 * window.__dashboardTableThresholdsFixture: every metric read with its
 * window and grouping (aggregates), every query of a widget (asked), every
 * query whose empty result it asks about (explained), every read of the
 * followed monitor (monitorReads), every save (saves), and every read the
 * fixture does not model (unexpected - the suite fails on any). setMonitor()
 * on it changes the monitor's status for the reads that follow.
 */
import "Common/UI/Styles/Theme.css";
import React from "react";
import { createRoot } from "react-dom/client";
import {
  BrowserRouter,
  Route as PageRoute,
  Routes,
  useLocation,
  useNavigate,
  useParams,
} from "react-router-dom";
import i18next from "i18next";
import { followLanguageForDates } from "Common/UI/Utils/DateDisplayLanguage";
import { initReactI18next } from "react-i18next";
import DashboardViewLayout from "../../../App/FeatureSet/Dashboard/src/Pages/Dashboards/View/Layout";
import DashboardViewPage from "../../../App/FeatureSet/Dashboard/src/Pages/Dashboards/View/Index";
import MetricsPromQLPage from "../../../App/FeatureSet/Dashboard/src/Pages/Metrics/PromQL";
import Dashboard from "Common/Models/DatabaseModels/Dashboard";
import DatabaseBaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import MetricType from "Common/Models/DatabaseModels/MetricType";
import Project from "Common/Models/DatabaseModels/Project";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import ObjectID from "Common/Types/ObjectID";
import Permission from "Common/Types/Permission";
import PermissionScope from "Common/Types/Database/AccessControl/PermissionScope";
import API from "Common/UI/Utils/API/API";
import AnalyticsModelAPI from "Common/UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import PermissionUtil from "Common/UI/Utils/Permission";
import ProjectUtil from "Common/UI/Utils/Project";
import UserUtil from "Common/UI/Utils/User";
import ToastRegion from "Common/UI/Components/Toast/ToastRegion";
import EN from "../../../App/FeatureSet/Dashboard/src/Locales/en.json";
import { localeResources } from "../../SuiteHelpers/FixtureLocales";
import {
  CPU_OVER_TIME,
  DASHBOARD_ID,
  HOSTS,
  METRIC_TYPES,
  PROJECT_ID,
  buildConfig,
  pointsFor,
} from "./Boards";
import {
  EMPTY_QUERIES_DASHBOARD_ID,
  EMPTY_QUERIES_DATA_SOURCES,
  EMPTY_QUERIES_METRIC_NAMES,
  buildEmptyQueriesConfig,
  emptyQueriesAnswer,
  emptyQueryReasons,
  prometheusAnswer,
} from "./EmptyQueriesBoard";
import {
  MONITOR_ID,
  PORTS_DASHBOARD_ID,
  PORT_METRIC_TYPES,
  buildPortsConfig,
  followedMonitorStatus,
  portPointsFor,
  portsQueryAnswer,
} from "./PortsBoard";

const USER_ID = "40000000-0000-4000-8000-000000005231";

const BOARDS = [
  {
    id: DASHBOARD_ID,
    key: "dashboard-table-thresholds-fixture-board",
    name: "Fleet health",
    description: "CPU, memory and disk, per host",
    buildConfig: buildConfig,
    metricTypes: METRIC_TYPES,
    pointsFor: pointsFor,
  },
  {
    id: PORTS_DASHBOARD_ID,
    key: "dashboard-table-thresholds-fixture-ports-board",
    name: "Firewall ports",
    description: "Every interface, in a word where a number says little",
    buildConfig: buildPortsConfig,
    metricTypes: PORT_METRIC_TYPES,
    pointsFor: portPointsFor,
    queryAnswer: portsQueryAnswer,
    dataSources: [],
  },
  {
    id: EMPTY_QUERIES_DASHBOARD_ID,
    key: "dashboard-table-thresholds-fixture-empty-queries-board",
    name: "Checkout",
    description: "Orders and payments, by service",
    buildConfig: buildEmptyQueriesConfig,
    metricTypes: EMPTY_QUERIES_METRIC_NAMES.map((name) => {
      return [name, ""];
    }),
    queryAnswer: emptyQueriesAnswer,
    dataSources: EMPTY_QUERIES_DATA_SOURCES,
  },
];

const address = window.location.pathname.toLowerCase();
const isPromQLTab = address.endsWith("/metrics/promql");
// The dashboard that the page opens, or whose metrics the PromQL tab reads.
const board =
  BOARDS.find((candidate) => {
    return address.includes(candidate.id);
  }) || BOARDS[isPromQLTab ? 2 : 0];

const params = new URLSearchParams(window.location.search);
const language = ["de", "fa", "ar"].includes(params.get("lang"))
  ? params.get("lang")
  : "en";

let monitorState = params.get("monitor") || "down";

const record = {
  aggregates: [],
  asked: [],
  explained: [],
  monitorReads: 0,
  setMonitor: (state) => {
    monitorState = state;
  },
  saves: [],
  unexpected: [],
  // What the metric reads are answered with, for the suite to work out each cell.
  readings: { hosts: HOSTS, cpuOverTime: CPU_OVER_TIME },
};

window.__dashboardTableThresholdsFixture = record;

function unexpected(call) {
  record.unexpected.push(call);
}

function idOf(value) {
  if (!value) {
    return "";
  }

  if (typeof value === "object" && value._id) {
    return value._id.toString().toLowerCase();
  }

  return value.toString().toLowerCase();
}

// The board as last saved in this tab, or as the fixture ships it.
function storedConfig() {
  try {
    const stored = window.sessionStorage.getItem(board.key);

    if (stored) {
      return JSON.parse(stored);
    }
  } catch {
    // A board that cannot be read is the shipped one.
  }

  return board.buildConfig();
}

function storeConfig(config) {
  window.sessionStorage.setItem(board.key, JSON.stringify(config));
}

// ---- who is signed in -------------------------------------------------------

const heldPermissions = [Permission.ProjectOwner];

const project = new Project();
project._id = PROJECT_ID;
project.name = "Acme";

UserUtil.isMasterAdmin = () => false;
UserUtil.getUserId = () => new ObjectID(USER_ID);
PermissionUtil.getAllPermissions = () => [
  ...heldPermissions,
  Permission.Public,
  Permission.User,
  Permission.CurrentUser,
];
PermissionUtil.getProjectPermissions = () => ({
  _type: "UserTenantAccessPermission",
  projectId: new ObjectID(PROJECT_ID),
  permissions: heldPermissions.map((permission) => ({
    _type: "UserPermission",
    permission: permission,
    labelIds: [],
    isBlockPermission: false,
    scope: PermissionScope.All,
  })),
});
PermissionUtil.getGlobalPermissions = () => ({
  _type: "UserGlobalAccessPermission",
  globalPermissions: [
    Permission.Public,
    Permission.User,
    Permission.CurrentUser,
  ],
  projectIds: [new ObjectID(PROJECT_ID)],
});
ProjectUtil.getCurrentProjectId = () => new ObjectID(PROJECT_ID);
ProjectUtil.getCurrentProject = () => project;
ModelAPI.getCommonHeaders = () => ({ tenantid: PROJECT_ID });
AnalyticsModelAPI.getCommonHeaders = () => ({ tenantid: PROJECT_ID });

// ---- the data boundary -------------------------------------------------------

function tableOf(options) {
  return new options.modelType().tableName;
}

ModelAPI.getItem = async (options) => {
  const table = tableOf(options);

  if (table === "Dashboard" && idOf(options.id) === board.id) {
    const dashboard = new Dashboard();
    dashboard._id = board.id;
    dashboard.projectId = new ObjectID(PROJECT_ID);
    dashboard.name = board.name;
    dashboard.description = board.description;
    dashboard.isArchived = false;
    dashboard.dashboardViewConfig = storedConfig();
    return dashboard;
  }

  unexpected(`getItem ${table}`);
  return null;
};

ModelAPI.getList = async (options) => {
  const table = tableOf(options);

  if (table === "Monitor") {
    // The one monitor a widget follows, or the settings' list of them.
    if (idOf(options.query && options.query._id) === MONITOR_ID) {
      record.monitorReads++;

      if (monitorState === "unread") {
        throw new Error("The monitor could not be read.");
      }

      const status = followedMonitorStatus(monitorState);
      const data = status
        ? [
            DatabaseBaseModel.fromJSON(
              {
                _type: "Monitor",
                _id: MONITOR_ID,
                currentMonitorStatus: status,
              },
              options.modelType,
            ),
          ]
        : [];

      return { data, count: data.length, skip: 0, limit: 1 };
    }

    const data = [
      { _type: "Monitor", _id: MONITOR_ID, name: "Core uplink" },
      {
        _type: "Monitor",
        _id: "a0000000-0000-4000-8000-000022006002",
        name: "Checkout website",
      },
    ].map((row) => {
      return DatabaseBaseModel.fromJSON(row, options.modelType);
    });

    return { data, count: data.length, skip: 0, limit: data.length };
  }

  // The outside systems that a widget's settings offer.
  if (board.dataSources && table === "DataSource") {
    const data = board.dataSources.map((row) => {
      return DatabaseBaseModel.fromJSON(row, options.modelType);
    });

    return { data, count: data.length, skip: 0, limit: data.length };
  }

  /*
   * What the widgets of a Data Source's dashboard look for besides: the
   * changes a chart marks, and the other choices of the settings. None.
   */
  if (
    board.queryAnswer &&
    ["Alert", "Incident", "TelemetryService"].includes(table)
  ) {
    return { data: [], count: 0, skip: 0, limit: 10 };
  }

  if (table === "MetricType") {
    const data = board.metricTypes.map(([name, unit]) => {
      const metricType = new MetricType();
      metricType.name = name;
      metricType.unit = unit;
      return metricType;
    });

    return { data, count: data.length, skip: 0, limit: data.length };
  }

  unexpected(`getList ${table}`);
  return { data: [], count: 0, skip: 0, limit: 10 };
};

ModelAPI.count = async (options) => {
  unexpected(`count ${tableOf(options)}`);
  return 0;
};
ModelAPI.getCount = ModelAPI.count;

ModelAPI.updateById = async (options) => {
  const table = tableOf(options);

  if (table === "Dashboard") {
    const config = JSON.parse(JSON.stringify(options.data.dashboardViewConfig));

    record.saves.push({ dashboardViewConfig: config });
    storeConfig(config);
    return new HTTPResponse(200, {}, {});
  }

  unexpected(`updateById ${table}`);
  return new HTTPResponse(200, {}, {});
};

function timestampOf(value) {
  return value ? new Date(value).getTime() : null;
}

AnalyticsModelAPI.getList = async (options) => {
  // What a chart looks for beside its series: changes and exemplars. None.
  if (
    board.queryAnswer &&
    ["ChangeEventV1", "MetricItemV3"].includes(tableOf(options))
  ) {
    return { data: [], count: 0, skip: 0, limit: 10 };
  }

  unexpected(`analytics getList ${tableOf(options)}`);
  return { data: [], count: 0, skip: 0, limit: 10 };
};

AnalyticsModelAPI.count = async (options) => {
  unexpected(`analytics count ${tableOf(options)}`);
  return 0;
};

AnalyticsModelAPI.aggregate = async (options) => {
  const aggregateBy = options.aggregateBy || {};
  const start = timestampOf(aggregateBy.startTimestamp);
  const end = timestampOf(aggregateBy.endTimestamp);
  const metricName =
    (aggregateBy.query && aggregateBy.query.name) || "unknown.metric";
  const points = board.pointsFor({
    start: start || Date.now() - 60 * 60 * 1000,
    end: end || Date.now(),
    metricName,
    groupByAttributeKeys: aggregateBy.groupByAttributeKeys,
  });

  record.aggregates.push({
    start,
    end,
    metricName,
    groupByAttributeKeys: aggregateBy.groupByAttributeKeys || [],
    count: points.length,
  });

  // Newest first, as the metrics API answers.
  return {
    data: points
      .slice()
      .reverse()
      .map((point) => {
        return {
          timestamp: new Date(point.time),
          value: point.value,
          ...(point.attributes ? { attributes: point.attributes } : {}),
        };
      }),
  };
};

const PROMETHEUS_API = "/prometheus/api/v1";

API.post = async (options) => {
  const url = String(options && options.url);

  // The editor's attribute suggestions, loaded in the background.
  if (url.indexOf("/telemetry/metrics/get-attributes") >= 0) {
    return new HTTPResponse(200, { attributes: ["host.name"] }, {});
  }

  if (url.indexOf("/telemetry/metrics/get-attribute-values") >= 0) {
    return new HTTPResponse(200, { values: [] }, {});
  }

  if (
    board.queryAnswer &&
    url.indexOf("/telemetry/metrics/has-exemplars") >= 0
  ) {
    return new HTTPResponse(200, { hasExemplars: false }, {});
  }

  if (board.queryAnswer && url.indexOf("/data-source/query") >= 0) {
    record.asked.push(options.data.query);
    return new HTTPResponse(
      200,
      {
        result: board.queryAnswer({
          query: options.data.query,
          resultKind: options.data.resultKind,
          now: Date.now(),
        }),
      },
      {},
    );
  }

  // Why a query came back empty.
  if (url.indexOf("/telemetry/metrics/explain-empty-query") >= 0) {
    record.explained.push(options.data.query);
    return new HTTPResponse(
      200,
      { reasons: emptyQueryReasons(options.data.query) },
      {},
    );
  }

  // A query of the PromQL tab.
  if (isPromQLTab && url.indexOf(PROMETHEUS_API) >= 0) {
    return new HTTPResponse(
      200,
      prometheusAnswer({
        path: url.slice(url.indexOf(PROMETHEUS_API) + PROMETHEUS_API.length),
        query: options.data.query,
        now: Date.now(),
      }),
      {},
    );
  }

  unexpected(`API.post ${url}`);
  return new HTTPResponse(200, {}, {});
};

API.get = async (options) => {
  const url = String(options && options.url);

  // The metrics that the PromQL tab offers, by their PromQL names.
  if (isPromQLTab && url.endsWith(`${PROMETHEUS_API}/label/__name__/values`)) {
    return new HTTPResponse(
      200,
      { status: "success", data: EMPTY_QUERIES_METRIC_NAMES },
      {},
    );
  }

  unexpected(`API.get ${url}`);
  return new HTTPResponse(200, {}, {});
};

// ---- the Dashboard's words --------------------------------------------------

/*
 * English, the fallback, is in the bundle; German, Persian and Arabic are
 * each a chunk of its own, loaded only by a page drawn in that language, as
 * the Dashboard loads a locale (src/Utils/I18nLocaleLoader.ts), and built as
 * the Dashboard ships them (server.js, SuiteHelpers/FixtureLocalesBuild.js).
 * Imported whole, they were parsed on every page load of every test (#8366).
 */
const LOCALE_LOADERS = {
  de: () => {
    return import("../../../App/FeatureSet/Dashboard/src/Locales/de.json");
  },
  fa: () => {
    return import("../../../App/FeatureSet/Dashboard/src/Locales/fa.json");
  },
  ar: () => {
    return import("../../../App/FeatureSet/Dashboard/src/Locales/ar.json");
  },
};

await i18next.use(initReactI18next).init({
  lng: language,
  fallbackLng: "en",
  resources: await localeResources({
    language: language,
    english: EN,
    loaders: LOCALE_LOADERS,
  }),
  interpolation: { escapeValue: false },
  keySeparator: false,
  nsSeparator: false,
});
// Dates in the reader's language ("vor 2 Stunden"), as Utils/i18n.ts sets them.
followLanguageForDates(i18next);
document.documentElement.lang = language;
document.documentElement.dir =
  language === "fa" || language === "ar" ? "rtl" : "ltr";

// ---- the page ------------------------------------------------------------------

/*
 * Around a page, once the router's hooks are handed to Navigation (App.tsx
 * does that for every page).
 */
function Shell(props) {
  Navigation.setNavigateHook(useNavigate());
  Navigation.setLocation(useLocation());
  Navigation.setParams(useParams());

  return (
    <main className="mx-auto max-w-[1440px] px-4 py-6 sm:px-8">
      {props.children}
    </main>
  );
}

// The dashboard's real view layout around its page, as the Dashboard draws it.
function LayoutShell() {
  return (
    <Shell>
      <DashboardViewLayout
        pageRoute={Navigation.getCurrentRoute()}
        currentProject={project}
        hasPaymentMethod={true}
      />
    </Shell>
  );
}

function PromQLTab() {
  return (
    <Shell>
      <MetricsPromQLPage
        pageRoute={Navigation.getCurrentRoute()}
        currentProject={project}
        hasPaymentMethod={true}
      />
    </Shell>
  );
}

function Page() {
  return (
    <DashboardViewPage
      pageRoute={Navigation.getCurrentRoute()}
      currentProject={project}
      hasPaymentMethod={true}
    />
  );
}

/*
 * Navigates as the Dashboard does (its src/Index.tsx): each navigation renders
 * at once, not in a React transition (Tests/Ops/E2EFixtureRouters).
 */
createRoot(document.getElementById("root")).render(
  <>
    <BrowserRouter useTransitions={false}>
      <Routes>
        <PageRoute
          path="/dashboard/:projectId/dashboards/:id"
          element={<LayoutShell />}
        >
          <PageRoute index element={<Page />} />
        </PageRoute>
        <PageRoute
          path="/dashboard/:projectId/metrics/promql"
          element={<PromQLTab />}
        />
      </Routes>
    </BrowserRouter>
    <ToastRegion />
  </>,
);
