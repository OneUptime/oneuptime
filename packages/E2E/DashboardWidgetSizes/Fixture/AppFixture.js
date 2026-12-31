/*
 * The dashboard inside OneUptime, as a signed-in member opens it: the real
 * view layout (Pages/Dashboards/View/Layout) around the real Dashboard page
 * (Pages/Dashboards/View/Index -> Components/Dashboard/DashboardView), with
 * only the data boundary replaced: ModelAPI, AnalyticsModelAPI and API.
 *
 * The fixture's server keeps the dashboard's config for the tab
 * (sessionStorage), so Save Changes followed by a reload opens what was
 * saved. Steered by the query string (Boards.js readOptions), and:
 *
 *   - lang=de          the Dashboard's German words; lang=fa its Persian,
 *                      read right to left
 *   - theme=dark       (read by server.js) the dark theme
 *   - view=full-screen the product's own: the dashboard over the window
 *
 * Every save with the config it wrote (saves), and every read the fixture
 * does not model (unexpected - the suite fails on any), are recorded on
 * window.__dashboardWidgetSizesFixture.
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
import Dashboard from "Common/Models/DatabaseModels/Dashboard";
import DatabaseBaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import MetricType from "Common/Models/DatabaseModels/MetricType";
import Project from "Common/Models/DatabaseModels/Project";
import JSONFunctions from "Common/Types/JSONFunctions";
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
import ToastRegion from "Common/UI/Components/Toast/ToastRegion";
import UserUtil from "Common/UI/Utils/User";
import EN from "../../../App/FeatureSet/Dashboard/src/Locales/en.json";
import { localeResources } from "../../SuiteHelpers/FixtureLocales";
import {
  aggregateAnswer,
  resourceListAnswer,
} from "../../PublicDashboardTheme/Fixture/Data";
import {
  DASHBOARD_ID,
  METRIC_TYPES,
  PROJECT_ID,
  buildConfig,
  logBuckets,
  promQLSeries,
  promQLTable,
  readOptions,
  securityEvents,
  traceGroups,
  traceSeries,
  withFigure,
} from "./Boards";

const USER_ID = "40000000-0000-4000-8000-000000022008";

const params = new URLSearchParams(window.location.search);
const language = ["de", "fa"].includes(params.get("lang"))
  ? params.get("lang")
  : "en";
const options = readOptions(params);
const BOARD_KEY = `dashboard-widget-sizes-fixture-${JSON.stringify(options)}`;

const NOW = Date.now();

const record = {
  saves: [],
  unexpected: [],
};

window.__dashboardWidgetSizesFixture = record;

function unexpected(call) {
  record.unexpected.push(call);
}

// ---- the fixture's server: the dashboard's stored config, for the tab ------

function storedConfig() {
  try {
    const stored = window.sessionStorage.getItem(BOARD_KEY);

    if (stored) {
      return JSON.parse(stored);
    }
  } catch {
    // Nothing kept: the dashboard as created.
  }

  return buildConfig(options);
}

function storeConfig(config) {
  window.sessionStorage.setItem(BOARD_KEY, JSON.stringify(config));
}

// ---- who is signed in: the project's owner ----------------------------------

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

function tableOf(request) {
  return new request.modelType().tableName;
}

// The resource each list widget reads, as Data.js names it.
const RESOURCES = {
  Incident: "incident",
  Alert: "alert",
  Monitor: "monitor",
  ServiceLevelObjective: "slo-list",
  KubernetesResource: "kubernetes-resource",
  Host: "host",
  NetworkSite: "network-site",
};

const ANALYTICS_RESOURCES = {
  LogItemV3: "log",
  SpanItemV3: "span",
};

// What the charts look for beside their series: changes and exemplars. None.
const ANALYTICS_EXTRAS = ["ChangeEventV1", "MetricItemV3"];

/*
 * The settings' choices (statuses, labels...), and what a security widget
 * with nothing to show looks for, to say whether anything sends it events:
 * none.
 */
const EMPTY_TABLES = [
  "SecurityLogSource",
  "SecurityTelemetrySource",
  "MonitorStatus",
  "Label",
  "IncidentSeverity",
  "IncidentState",
  "AlertSeverity",
  "AlertState",
  "KubernetesCluster",
  "NetworkSiteType",
  "DataSource",
];

const listOf = (data) => {
  return { data, count: data.length, skip: 0, limit: data.length || 10 };
};

const rowsOf = (resource, request) => {
  return resourceListAnswer(
    resource,
    { select: request.select, query: {} },
    options.isEmpty,
  ).body.data;
};

ModelAPI.getItem = async (request) => {
  const table = tableOf(request);

  if (table === "Dashboard") {
    const dashboard = new Dashboard();
    dashboard._id = DASHBOARD_ID;
    dashboard.projectId = new ObjectID(PROJECT_ID);
    dashboard.name = "Operations wall";
    dashboard.description = "Every widget at its smallest";
    dashboard.isArchived = false;
    dashboard.dashboardViewConfig = storedConfig();
    return dashboard;
  }

  if (table === "ServiceLevelObjective") {
    return DatabaseBaseModel.fromJSON(
      rowsOf("slo", request)[0],
      request.modelType,
    );
  }

  unexpected(`getItem ${table}`);
  return null;
};

ModelAPI.updateById = async (request) => {
  const table = tableOf(request);

  if (table === "Dashboard") {
    const config = JSON.parse(JSON.stringify(request.data.dashboardViewConfig));

    record.saves.push({ dashboardViewConfig: config });
    storeConfig(config);
    return new HTTPResponse(200, {}, {});
  }

  unexpected(`updateById ${table}`);
  return new HTTPResponse(200, {}, {});
};

ModelAPI.getList = async (request) => {
  const table = tableOf(request);
  const resource = RESOURCES[table];

  if (resource) {
    return listOf(
      rowsOf(resource, request).map((row) => {
        return DatabaseBaseModel.fromJSON(row, request.modelType);
      }),
    );
  }

  if (table === "MetricType") {
    return listOf(
      METRIC_TYPES.map(([name, unit]) => {
        const metricType = new MetricType();
        metricType.name = name;
        metricType.unit = unit;
        return metricType;
      }),
    );
  }

  if (!EMPTY_TABLES.includes(table)) {
    unexpected(`getList ${table}`);
  }

  return listOf([]);
};

ModelAPI.count = async (request) => {
  unexpected(`count ${tableOf(request)}`);
  return 0;
};
ModelAPI.getCount = ModelAPI.count;

AnalyticsModelAPI.getList = async (request) => {
  const table = tableOf(request);

  if (table === "SecurityEventItemV1") {
    return listOf(options.isEmpty ? [] : securityEvents(NOW));
  }

  const resource = ANALYTICS_RESOURCES[table];

  if (resource) {
    return listOf(
      rowsOf(resource, request).map((row) => {
        return JSONFunctions.deserialize(row);
      }),
    );
  }

  if (!ANALYTICS_EXTRAS.includes(table)) {
    unexpected(`analytics getList ${table}`);
  }

  return listOf([]);
};

AnalyticsModelAPI.count = async (request) => {
  unexpected(`analytics count ${tableOf(request)}`);
  return 0;
};

AnalyticsModelAPI.aggregate = async (request) => {
  const answer = aggregateAnswer(
    {
      aggregateBy: JSON.parse(
        JSON.stringify(JSONFunctions.serializeValue(request.aggregateBy || {})),
      ),
    },
    options.isEmpty,
    100,
  );

  return {
    data: withFigure(answer.body.data, options).map((point) => {
      return { ...point, timestamp: new Date(point.timestamp.value) };
    }),
  };
};

const respond = (body) => {
  return new HTTPResponse(200, JSON.parse(JSON.stringify(body)), {});
};

API.post = async (request) => {
  const url = String(request && request.url);
  const body = (request && request.data) || {};

  if (url.indexOf("/telemetry/logs/histogram") >= 0) {
    return respond(options.isEmpty ? { buckets: [] } : logBuckets(NOW));
  }

  if (url.indexOf("/telemetry/traces/analytics") >= 0) {
    if (options.isEmpty) {
      return respond({ data: [] });
    }

    return respond(
      body.chartType === "table" ? traceGroups() : traceSeries(NOW, options),
    );
  }

  if (url.indexOf("/data-source/query") >= 0) {
    if (body.resultKind === "Table") {
      return respond({
        result: options.isEmpty
          ? { columns: [], rows: [] }
          : promQLTable(NOW, options),
      });
    }

    return respond({
      result: options.isEmpty ? { data: [] } : promQLSeries(NOW, options),
    });
  }

  if (url.indexOf("/telemetry/metrics/has-exemplars") >= 0) {
    return respond({ hasExemplars: false });
  }

  // The settings' attribute suggestions, loaded in the background.
  if (url.indexOf("/get-attributes") >= 0) {
    return respond({ attributes: ["service.name"] });
  }

  unexpected(`API.post ${url}`);
  return new HTTPResponse(200, {}, {});
};

API.get = async (request) => {
  unexpected(`API.get ${String(request && request.url)}`);
  return new HTTPResponse(200, {}, {});
};

// ---- the Dashboard's words --------------------------------------------------

/*
 * English, the fallback, is in the bundle; the others are chunks of their
 * own, loaded only by a page drawn in that language, as the Dashboard loads
 * a locale (src/Utils/I18nLocaleLoader.ts).
 */
const LOCALE_LOADERS = {
  de: () => {
    return import("../../../App/FeatureSet/Dashboard/src/Locales/de.json");
  },
  fa: () => {
    return import("../../../App/FeatureSet/Dashboard/src/Locales/fa.json");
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
// Persian reads right to left, as the Dashboard sets it (Common/UI/Utils/PageLanguage).
document.documentElement.dir = language === "fa" ? "rtl" : "ltr";

// ---- the page ------------------------------------------------------------------

function LayoutShell() {
  Navigation.setNavigateHook(useNavigate());
  Navigation.setLocation(useLocation());
  Navigation.setParams(useParams());

  // No widest width: a board fills the window it is given, wide ones too.
  return (
    <main className="px-4 py-6 sm:px-8">
      <DashboardViewLayout
        pageRoute={Navigation.getCurrentRoute()}
        currentProject={project}
        hasPaymentMethod={true}
      />
    </main>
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
      </Routes>
    </BrowserRouter>
    <ToastRegion />
  </>,
);
