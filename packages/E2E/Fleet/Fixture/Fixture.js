/*
 * Offline fixture for Inventory > Fleet: the production Inventory layout and
 * side menu with the Fleet page, under their real RouteMap patterns. Only the
 * data boundary (ModelAPI, API, Realtime) and the signed-in user are replaced.
 * Every record is made up, for an "Acme Retail" workspace (Fixture/Data.js).
 *
 * Scenarios are picked with query parameters, parsed once at load. The page
 * keeps what it is filtered by in the address and drops what it does not
 * know, so they are remembered for the visit (sessionStorage) and hold
 * through a reload and through the links of the page:
 *
 *   ?fleet=     medium (default, 300 agents) | small (3) | large (3,000) |
 *               empty
 *   ?calm=1     nothing is down, old or paused
 *   ?fail=      hosts: that list fails, as a server that answers 500 does |
 *               all: every one does
 *   ?lang=      de or fa reads the German or Persian locale file (Persian
 *               lays the page out right to left)
 *   ?theme=     dark adds html.dark (server.js)
 *
 * Every read is recorded on window.__fleetFixture: listRequests, countRequests,
 * aiAgentRequests and unhandled - anything the fixture does not model. The spec
 * keeps `unhandled` empty. window.__fleetFixture.fleet holds the records.
 */
import React from "react";
import { createRoot } from "react-dom/client";
import {
  BrowserRouter,
  Route,
  Routes,
  useLocation,
  useNavigate,
  useParams,
} from "react-router-dom";
import i18next from "i18next";
import { initReactI18next } from "react-i18next";
import { localeResources } from "../../SuiteHelpers/FixtureLocales";
import en from "../../../App/FeatureSet/Dashboard/src/Locales/en.json";
import InventoryLayout from "../../../App/FeatureSet/Dashboard/src/Pages/Inventory/Layout";
import InventoryFleet from "../../../App/FeatureSet/Dashboard/src/Pages/Inventory/Fleet";
import {
  AgentKind,
  getAgentLatestVersion,
} from "../../../App/FeatureSet/Dashboard/src/Components/AgentVersion/AgentKind";
import RouteMap from "../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import PageMap from "../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import Project from "Common/Models/DatabaseModels/Project";
import { RESOURCE_AI_ACCESS_AGENTS_PATH } from "Common/Types/AI/ResourceAiAccessApi";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import BadDataException from "Common/Types/Exception/BadDataException";
import ObjectID from "Common/Types/ObjectID";
import Permission from "Common/Types/Permission";
import API from "Common/UI/Utils/API/API";
import AnalyticsModelAPI from "Common/UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import PermissionUtil from "Common/UI/Utils/Permission";
import ProjectUtil from "Common/UI/Utils/Project";
import Realtime from "Common/UI/Utils/Realtime";
import UserUtil from "Common/UI/Utils/User";
import { followLanguageForPage } from "Common/UI/Utils/PageLanguage";
import { followLanguageForDates } from "Common/UI/Utils/DateDisplayLanguage";
import {
  PROJECT_ID,
  SERVER_VERSION,
  buildAiAgents,
  buildFleet,
  uuid,
} from "./Data";

/*
 * ---------------------------------------------------------------------------
 * Scenario switches
 * ---------------------------------------------------------------------------
 */
const SCENARIO_KEY = "fleet-fixture-scenario";
const params = new URLSearchParams(window.location.search);
const remembered = JSON.parse(
  window.sessionStorage.getItem(SCENARIO_KEY) || "{}",
);

function switchOf(name, values, fallback) {
  const wanted = params.get(name) || remembered[name];
  return values.includes(wanted) ? wanted : fallback;
}

const scenario = {
  fleet: switchOf("fleet", ["small", "large", "empty"], "medium"),
  calm: switchOf("calm", ["1"], ""),
  fail: switchOf("fail", ["hosts", "all"], ""),
  lang: switchOf("lang", ["de", "fa"], "en"),
};
window.sessionStorage.setItem(SCENARIO_KEY, JSON.stringify(scenario));

const LOADED_AT = Date.now();
const projectObjectId = new ObjectID(PROJECT_ID);
const project = Object.assign(new Project(), {
  _id: PROJECT_ID,
  name: "Acme Retail",
});

const fleetScenario = {
  fleet: scenario.fleet,
  isCalm: scenario.calm === "1",
};
const store = {
  ...buildFleet(fleetScenario, LOADED_AT, (agentKind) => {
    return getAgentLatestVersion(AgentKind[agentKind], SERVER_VERSION);
  }),
  // What the side menu counts and lists.
  InventoryItem: [],
};
const aiAgents = buildAiAgents(fleetScenario, LOADED_AT);

const fixture = {
  fleet: store,
  listRequests: [],
  countRequests: [],
  aiAgentRequests: [],
  unhandled: [],
};
window.__fleetFixture = fixture;

/*
 * ---------------------------------------------------------------------------
 * The records, read as the server reads them
 * ---------------------------------------------------------------------------
 */
function tableName(modelType) {
  return new modelType().tableName || modelType.name;
}

function plain(value) {
  if (value instanceof ObjectID) {
    return value.toString();
  }
  if (value instanceof Date) {
    return value.toISOString();
  }
  if (value && typeof value === "object" && "_id" in value) {
    return String(value._id);
  }
  return value;
}

function serialize(value) {
  return JSON.parse(JSON.stringify(value ?? null));
}

function rows(modelType, query) {
  const records = store[tableName(modelType)];
  // The server lists no kind of record without a path of its own.
  if (!records || !new modelType().getCrudApiPath()) {
    return null;
  }
  return records
    .filter((record) => {
      return Object.entries(query || {}).every(([column, wanted]) => {
        return plain(record[column]) === plain(wanted);
      });
    })
    .sort((left, right) => {
      return left._id < right._id ? -1 : 1;
    });
}

function fails(name) {
  return (
    scenario.fail === "all" || (scenario.fail === "hosts" && name === "Host")
  );
}

ModelAPI.getList = async (options) => {
  const modelName = tableName(options.modelType);
  fixture.listRequests.push({
    modelName,
    query: serialize(options.query),
    select: serialize(options.select),
    limit: options.limit,
    skip: options.skip,
  });

  const data = rows(options.modelType, options.query);
  if (!data) {
    fixture.unhandled.push({ kind: "getList", modelName });
    // As the function it stands in for refuses it.
    throw new BadDataException("This model does not support list operations.");
  }
  if (modelName !== "InventoryItem" && fails(modelName)) {
    throw new HTTPErrorResponse(500, { message: "Server Error" }, {});
  }

  const skip = options.skip || 0;
  const limit = options.limit || 10;
  return {
    data: data.slice(skip, skip + limit).map((record) => {
      // Only what was asked for, as the server answers.
      const answer = new options.modelType();
      for (const column of ["_id", ...Object.keys(options.select || {})]) {
        if (record[column] !== undefined) {
          answer[column] = record[column];
        }
      }
      return answer;
    }),
    count: data.length,
    skip: skip,
    limit: limit,
  };
};

ModelAPI.count = async (options) => {
  const modelName = tableName(options.modelType);
  fixture.countRequests.push({ modelName, query: serialize(options.query) });

  const data = rows(options.modelType, options.query);
  if (!data) {
    fixture.unhandled.push({ kind: "count", modelName });
    return 0;
  }
  return data.length;
};

ModelAPI.getItem = async (options) => {
  fixture.unhandled.push({
    kind: "getItem",
    modelName: tableName(options.modelType),
  });
  return null;
};

ModelAPI.getCommonHeaders = () => {
  return { tenantid: PROJECT_ID };
};

function handleAnalytics(kind, answer) {
  return async (options) => {
    fixture.unhandled.push({
      kind: `analytics-${kind}`,
      modelName: tableName(options.modelType),
    });
    return answer;
  };
}
AnalyticsModelAPI.aggregate = handleAnalytics("aggregate", { data: [] });
AnalyticsModelAPI.getList = handleAnalytics("getList", { data: [], count: 0 });
AnalyticsModelAPI.count = handleAnalytics("count", 0);

function handleApi(method) {
  return async (options) => {
    fixture.unhandled.push({
      kind: "api",
      method: options.method || method,
      url: String(options.url),
    });
    return new HTTPErrorResponse(404, { message: "Not modelled." }, {});
  };
}
const refuseUnknownPost = handleApi("POST");

// The AI agents come two at a time, from where the answer before stopped.
const AI_AGENTS_PER_ANSWER = 2;

API.get = handleApi("GET");
API.post = async (options) => {
  if (!String(options.url).endsWith(RESOURCE_AI_ACCESS_AGENTS_PATH)) {
    return await refuseUnknownPost(options);
  }

  const asked = serialize(options.data);
  fixture.aiAgentRequests.push(asked);
  if (fails("AI Agents")) {
    return new HTTPErrorResponse(500, { message: "Server Error" }, {});
  }

  const rest = aiAgents.filter((agent) => {
    return !asked.cursor || agent.agentId > asked.cursor;
  });
  const agents = rest.slice(0, AI_AGENTS_PER_ANSWER);
  return new HTTPResponse(
    200,
    {
      agents: agents,
      nextCursor:
        rest.length > agents.length ? agents[agents.length - 1].agentId : null,
    },
    {},
  );
};
API.put = handleApi("PUT");
API.delete = handleApi("DELETE");
API.fetch = handleApi("GET");

function subscribe() {
  return () => {};
}
Realtime.listenToAnalyticsModelEvent = subscribe;
Realtime.listenToModelEvent = subscribe;

/*
 * ---------------------------------------------------------------------------
 * The signed-in user: the project's owner
 * ---------------------------------------------------------------------------
 */
const GLOBAL_PERMISSIONS = [
  Permission.Public,
  Permission.User,
  Permission.CurrentUser,
];

UserUtil.isMasterAdmin = () => {
  return false;
};
UserUtil.getUserId = () => {
  return new ObjectID(uuid("80000000", 1));
};
UserUtil.getName = () => {
  return "Sam Patel";
};
UserUtil.getEmail = () => {
  return "sam@acme-retail.example";
};
PermissionUtil.getAllPermissions = () => {
  return [...GLOBAL_PERMISSIONS, Permission.ProjectOwner];
};
PermissionUtil.getGlobalPermissions = () => {
  return {
    _type: "UserGlobalAccessPermission",
    projectIds: [projectObjectId],
    globalPermissions: [...GLOBAL_PERMISSIONS],
  };
};
PermissionUtil.getProjectPermissions = () => {
  return {
    _type: "UserTenantAccessPermission",
    projectId: projectObjectId,
    permissions: [
      {
        _type: "UserPermission",
        permission: Permission.ProjectOwner,
        labelIds: [],
      },
    ],
  };
};
ProjectUtil.getCurrentProjectId = () => {
  return projectObjectId;
};
ProjectUtil.getCurrentProject = () => {
  return project;
};

/*
 * English, the fallback, is in the bundle; German and Persian are each a
 * chunk of its own, loaded only by a page drawn in that language, as the
 * Dashboard loads a locale (src/Utils/I18nLocaleLoader.ts), and built as the
 * Dashboard ships them (server.js, SuiteHelpers/FixtureLocalesBuild.js).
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
  lng: scenario.lang,
  fallbackLng: "en",
  resources: await localeResources({
    language: scenario.lang,
    english: en,
    loaders: LOCALE_LOADERS,
  }),
  interpolation: { escapeValue: false },
});
followLanguageForDates(i18next);
// <html lang> and <html dir> follow the language, as the Dashboard's do.
followLanguageForPage(i18next);

/*
 * ---------------------------------------------------------------------------
 * Router
 * ---------------------------------------------------------------------------
 */
function useNavigationHooks() {
  Navigation.setNavigateHook(useNavigate());
  Navigation.setLocation(useLocation());
  Navigation.setParams(useParams());
}

function withNavigation(Component, pageKey) {
  return function NavigatedPage() {
    useNavigationHooks();
    return (
      <Component
        pageRoute={RouteMap[pageKey]}
        currentProject={project}
        hasPaymentMethod={true}
      />
    );
  };
}

const FixtureLayout = withNavigation(InventoryLayout, PageMap.INVENTORY_ROOT);
const FleetPage = withNavigation(InventoryFleet, PageMap.INVENTORY_FLEET);

// A page the list links to that is not modelled: says where it is.
function StubPage() {
  useNavigationHooks();
  const location = useLocation();
  return (
    <main className="mx-auto max-w-3xl px-8 py-16">
      <h1 className="text-xl font-semibold text-gray-900">Not modelled</h1>
      <p
        data-testid="stub-page"
        className="mt-2 break-all font-mono text-sm text-gray-600"
      >
        {location.pathname}
        {location.search}
      </p>
    </main>
  );
}

function FixtureApp() {
  useNavigationHooks();

  return (
    <>
      <header
        data-testid="fixture-header"
        className="flex flex-wrap items-center justify-between gap-3 border-b border-gray-200 bg-white px-4 py-4 sm:px-6"
      >
        <div className="flex items-center gap-5">
          <span className="text-lg font-semibold text-gray-900">OneUptime</span>
          <span className="text-sm text-gray-500">Acme Retail</span>
        </div>
        <span className="text-xs text-gray-500">
          Preview workspace · Synthetic data
        </span>
      </header>
      <Routes>
        <Route element={<FixtureLayout />}>
          <Route
            path={RouteMap[PageMap.INVENTORY_FLEET].toString()}
            element={<FleetPage />}
          />
        </Route>
        <Route path="*" element={<StubPage />} />
      </Routes>
    </>
  );
}

createRoot(document.getElementById("root")).render(
  <BrowserRouter useTransitions={false}>
    <FixtureApp />
  </BrowserRouter>,
);
