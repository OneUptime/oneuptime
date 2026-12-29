/*
 * The two places inside OneUptime that draw a network on the world map, as a
 * signed-in member opens them (issue #22003):
 *
 *   - Network > Map: the real Network layout and Network Map page;
 *   - a dashboard with the Network Map widget: the real view layout and
 *     Dashboard page.
 *
 * Only the data boundary is replaced: ModelAPI, AnalyticsModelAPI and API,
 * answered from one network of stores (Sites.js), so both draw the same
 * sites. Steered by the query string, read before the app starts:
 *
 *   - sites=   which project (Sites.js): all (default) | region | healthy
 *   - board=   small: the widget at its smallest size, beside one drawn as a
 *              list
 *   - lang=    de | fa: the Dashboard's German or Persian words (Persian is
 *              read right to left)
 *   - theme=   dark (read by server.js)
 *
 * Every read is recorded on window.__networkMapFixture: every list with its
 * select and query (lists), every question to the map endpoints (posts), and
 * everything the fixture does not model (unexpected - the suite fails on
 * any).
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
import NetworkLayout from "../../../App/FeatureSet/Dashboard/src/Pages/Network/Layout";
import NetworkMapPage from "../../../App/FeatureSet/Dashboard/src/Pages/NetworkSite/NetworkMap";
import RouteMap from "../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import PageMap from "../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import Dashboard from "Common/Models/DatabaseModels/Dashboard";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import NetworkSite from "Common/Models/DatabaseModels/NetworkSite";
import NetworkSiteType from "Common/Models/DatabaseModels/NetworkSiteType";
import Project from "Common/Models/DatabaseModels/Project";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Color from "Common/Types/Color";
import ObjectID from "Common/Types/ObjectID";
import Permission from "Common/Types/Permission";
import PermissionScope from "Common/Types/Database/AccessControl/PermissionScope";
import DashboardNetworkMapComponentUtil from "Common/Utils/Dashboard/Components/DashboardNetworkMapComponent";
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
  PROJECT_ID,
  childrenAnswer,
  estateOf,
  mapAnswer,
  siteRows,
} from "./Sites";

const USER_ID = "40000000-0000-4000-8000-0000000022a3";
const DASHBOARD_ID = "db000000-0000-4000-8000-0000000022a3";
const MAP_WIDGET_ID = "c0000000-0000-4000-8000-0000000022a3";
const LIST_WIDGET_ID = "c0000000-0000-4000-8000-0000000022a4";

const params = new URLSearchParams(window.location.search);
const language = ["de", "fa"].includes(params.get("lang"))
  ? params.get("lang")
  : "en";
const isSmallBoard = params.get("board") === "small";
const estate = estateOf(params.get("sites"));

const record = { lists: [], posts: [], unexpected: [] };

window.__networkMapFixture = record;

const plain = (value) => {
  return JSON.parse(JSON.stringify(value || {}));
};

// ---- who is signed in: the project's owner ----------------------------------

const heldPermissions = [Permission.ProjectOwner];

const project = new Project();
project._id = PROJECT_ID;
project.name = "Acme Retail";

UserUtil.isMasterAdmin = () => {
  return false;
};
UserUtil.getUserId = () => {
  return new ObjectID(USER_ID);
};
PermissionUtil.getAllPermissions = () => {
  return [
    ...heldPermissions,
    Permission.Public,
    Permission.User,
    Permission.CurrentUser,
  ];
};
PermissionUtil.getProjectPermissions = () => {
  return {
    _type: "UserTenantAccessPermission",
    projectId: new ObjectID(PROJECT_ID),
    permissions: heldPermissions.map((permission) => {
      return {
        _type: "UserPermission",
        permission: permission,
        labelIds: [],
        isBlockPermission: false,
        scope: PermissionScope.All,
      };
    }),
  };
};
PermissionUtil.getGlobalPermissions = () => {
  return {
    _type: "UserGlobalAccessPermission",
    globalPermissions: [
      Permission.Public,
      Permission.User,
      Permission.CurrentUser,
    ],
    projectIds: [new ObjectID(PROJECT_ID)],
  };
};
ProjectUtil.getCurrentProjectId = () => {
  return new ObjectID(PROJECT_ID);
};
ProjectUtil.getCurrentProject = () => {
  return project;
};
ModelAPI.getCommonHeaders = () => {
  return { tenantid: PROJECT_ID };
};
AnalyticsModelAPI.getCommonHeaders = () => {
  return { tenantid: PROJECT_ID };
};

// ---- the dashboard ------------------------------------------------------------

const widget = (data) => {
  const component = DashboardNetworkMapComponentUtil.getDefaultComponent();
  component.componentId = new ObjectID(data.id);
  component.topInDashboardUnits = 0;
  component.leftInDashboardUnits = data.left;
  component.widthInDashboardUnits = data.width;
  component.heightInDashboardUnits = data.height;
  component.arguments = { ...component.arguments, ...data.arguments };
  return component;
};

const boardConfig = () => {
  return {
    _type: "DashboardViewConfig",
    heightInDashboardUnits: 12,
    components: isSmallBoard
      ? [
          widget({
            id: MAP_WIDGET_ID,
            left: 0,
            width: 4,
            height: 4,
            arguments: { title: "Stores" },
          }),
          widget({
            id: LIST_WIDGET_ID,
            left: 4,
            width: 8,
            height: 4,
            arguments: { title: "Stores by name", viewMode: "list" },
          }),
        ]
      : [
          widget({
            id: MAP_WIDGET_ID,
            left: 0,
            width: 8,
            height: 6,
            arguments: { title: "Stores" },
          }),
        ],
  };
};

// ---- the data boundary ---------------------------------------------------------

const siteModelOf = (row) => {
  const site = new NetworkSite();
  site._id = row._id;
  site.name = row.name;
  site.networkSiteType = new NetworkSiteType();
  site.networkSiteType.name = row.networkSiteType.name;

  if (row.latitude !== null) {
    site.latitude = row.latitude;
    site.longitude = row.longitude;
  }

  if (row.currentMonitorStatus) {
    const status = new MonitorStatus();
    status._id = row.currentMonitorStatus.id;
    status.name = row.currentMonitorStatus.name;
    status.color = new Color(row.currentMonitorStatus.color);
    status.priority = row.currentMonitorStatus.priority;
    status.isOperationalState = row.currentMonitorStatus.isOperationalState;
    status.isOfflineState = row.currentMonitorStatus.isOfflineState;
    site.currentMonitorStatus = status;
  }

  return site;
};

const tableOf = (options) => {
  return new options.modelType().tableName;
};

ModelAPI.getItem = async (options) => {
  if (
    tableOf(options) === "Dashboard" &&
    String(options.id).toLowerCase() === DASHBOARD_ID
  ) {
    const dashboard = new Dashboard();
    dashboard._id = DASHBOARD_ID;
    dashboard.projectId = new ObjectID(PROJECT_ID);
    dashboard.name = "Operations wall";
    dashboard.isArchived = false;
    dashboard.dashboardViewConfig = boardConfig();
    return dashboard;
  }

  record.unexpected.push(`getItem ${tableOf(options)}`);
  return null;
};

ModelAPI.getList = async (options) => {
  const table = tableOf(options);

  if (table === "NetworkSite") {
    record.lists.push({
      select: plain(options.select),
      query: plain(options.query),
      limit: options.limit,
    });
    const data = siteRows(estate).slice(0, options.limit).map(siteModelOf);

    return { data, count: data.length, skip: 0, limit: options.limit };
  }

  // What a widget's settings offer as choices.
  if (["NetworkSiteType", "MetricType"].includes(table)) {
    return { data: [], count: 0, skip: 0, limit: options.limit };
  }

  record.unexpected.push(`getList ${table}`);
  return { data: [], count: 0, skip: 0, limit: 10 };
};

ModelAPI.count = async (options) => {
  record.unexpected.push(`count ${tableOf(options)}`);
  return 0;
};
ModelAPI.getCount = ModelAPI.count;

ModelAPI.updateById = async (options) => {
  record.unexpected.push(`updateById ${tableOf(options)}`);
  return new HTTPResponse(200, {}, {});
};

API.post = async (options) => {
  const { pathname } = new URL(String(options.url));
  const data = plain(options.data);

  if (pathname.endsWith("/network-site/children")) {
    record.posts.push({ route: "children", data });
    return new HTTPResponse(
      200,
      plain(childrenAnswer(estate, data.siteId)),
      {},
    );
  }

  if (pathname.endsWith("/network-site/map")) {
    record.posts.push({ route: "map", data });
    return new HTTPResponse(
      200,
      plain(mapAnswer(estate, data.siteId, data.mode)),
      {},
    );
  }

  // The settings' suggestions, which the dashboard loads in the background.
  if (pathname.endsWith("/telemetry/metrics/get-attributes")) {
    return new HTTPResponse(200, { attributes: [] }, {});
  }

  record.unexpected.push(`API.post ${pathname}`);
  return new HTTPResponse(200, {}, {});
};

API.get = async (options) => {
  record.unexpected.push(`API.get ${String(options && options.url)}`);
  return new HTTPResponse(200, {}, {});
};

// ---- the Dashboard's words --------------------------------------------------------

// Each a chunk of its own, loaded by a page drawn in it (FixtureLocales.js).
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
// Dates in the reader's language, as the Dashboard's Utils/i18n.ts sets them.
followLanguageForDates(i18next);
document.documentElement.lang = language;
document.documentElement.dir = language === "fa" ? "rtl" : "ltr";

// ---- the pages ---------------------------------------------------------------------

const useNavigationHooks = () => {
  Navigation.setNavigateHook(useNavigate());
  Navigation.setLocation(useLocation());
  Navigation.setParams(useParams());
};

const pageProps = () => {
  return {
    pageRoute: Navigation.getCurrentRoute(),
    currentProject: project,
    hasPaymentMethod: true,
  };
};

function Shell(props) {
  useNavigationHooks();

  return (
    <main className="mx-auto max-w-[1440px] px-4 py-6 sm:px-8">
      <props.page {...pageProps()} />
    </main>
  );
}

function Page(props) {
  return <props.page {...pageProps()} />;
}

/*
 * Where a marker, a site's name or the side menu leads: a page that says
 * only which address it is at.
 */
function Elsewhere() {
  useNavigationHooks();
  const location = useLocation();

  return (
    <p data-testid="fixture-elsewhere" className="p-6 text-sm text-gray-700">
      {location.pathname}
    </p>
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
          element={<Shell page={DashboardViewLayout} />}
        >
          <PageRoute index element={<Page page={DashboardViewPage} />} />
        </PageRoute>
        <PageRoute element={<Shell page={NetworkLayout} />}>
          <PageRoute
            path={RouteMap[PageMap.NETWORK_SITE_MAP].toString()}
            element={<Page page={NetworkMapPage} />}
          />
        </PageRoute>
        <PageRoute path="*" element={<Elsewhere />} />
      </Routes>
    </BrowserRouter>
    <ToastRegion />
  </>,
);
