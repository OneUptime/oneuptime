/*
 * Offline fixture for a product's Slack page and its notification rules:
 * Incidents -> Workspace -> Slack and Monitors -> Workspace -> Slack. The
 * pages, the cards that say what each rule does, and the form that makes a
 * rule step by step are the production ones from this branch; only the
 * ModelAPI / API data boundary and the signed-in user's permissions are
 * replaced.
 *
 * The page's address says which product's page it is, as in the Dashboard:
 * /dashboard/<project>/monitors/workspace-connection-slack is Monitors', any
 * other Incidents'. Steered by the query string:
 *   - lang=<code>   the Dashboard's words in German, Japanese or Persian,
 *                   Persian laid out right to left
 *   - theme=dark    dark mode (set before the bundle by server.js)
 *
 * What the page sends is recorded on window.__fixture: `creates` and
 * `updates`, each with the rule as JSON, so the spec checks what was sent and
 * not only what was drawn; and `unhandled`, each request that this fixture
 * does not answer, which the spec expects to be empty.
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
import { initReactI18next } from "react-i18next";
import { followLanguageForDates } from "Common/UI/Utils/DateDisplayLanguage";
import { followLanguageForPage } from "Common/UI/Utils/PageLanguage";
import IncidentsSlackPage from "../../../App/FeatureSet/Dashboard/src/Pages/Incidents/WorkspaceConnectionSlack";
import MonitorsSlackPage from "../../../App/FeatureSet/Dashboard/src/Pages/Monitor/WorkspaceConnectionSlack";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import IncidentSeverity from "Common/Models/DatabaseModels/IncidentSeverity";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import Project from "Common/Models/DatabaseModels/Project";
import WorkspaceNotificationRule from "Common/Models/DatabaseModels/WorkspaceNotificationRule";
import WorkspaceProjectAuthToken from "Common/Models/DatabaseModels/WorkspaceProjectAuthToken";
import Route from "Common/Types/API/Route";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Color from "Common/Types/Color";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import Permission from "Common/Types/Permission";
import NotificationRuleEventType from "Common/Types/Workspace/NotificationRules/EventType";
import WorkspaceType from "Common/Types/Workspace/WorkspaceType";
import Page from "Common/UI/Components/Page/Page";
import SideMenu from "Common/UI/Components/SideMenu/SideMenu";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import PermissionUtil from "Common/UI/Utils/Permission";
import ProjectUtil from "Common/UI/Utils/Project";
import UserUtil from "Common/UI/Utils/User";
import EN from "../../../App/FeatureSet/Dashboard/src/Locales/en.json";
import { localeResources } from "../../SuiteHelpers/FixtureLocales";

const PROJECT_ID = "10000000-0000-4000-8000-0000000000a1";
const USER_ID = "30000000-0000-4000-8000-0000000000c1";

const params = new URLSearchParams(window.location.search);
const isMonitors = window.location.pathname.includes("/monitors/");
const language = ["de", "ja", "fa"].includes(params.get("lang"))
  ? params.get("lang")
  : "en";

window.__fixture = { creates: [], updates: [], unhandled: [] };

// ---- who is signed in -------------------------------------------------------

const HELD = [Permission.ProjectOwner];

UserUtil.isMasterAdmin = () => false;
UserUtil.getUserId = () => new ObjectID(USER_ID);
PermissionUtil.getAllPermissions = () => HELD;
PermissionUtil.getProjectPermissions = () => ({
  _type: "UserTenantAccessPermission",
  projectId: new ObjectID(PROJECT_ID),
  permissions: HELD.map((permission) => ({
    _type: "UserPermission",
    permission,
    labelIds: [],
    isBlockPermission: false,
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
ProjectUtil.getCurrentPlan = () => null;
ModelAPI.getCommonHeaders = () => ({ tenantid: PROJECT_ID });

// ---- what the server holds ---------------------------------------------------

function record(ModelType, fields) {
  const item = new ModelType();
  item._id = fields._id;
  item.id = new ObjectID(fields._id);
  item.createdAt = new Date("2026-10-10T09:00:00Z");
  item.updatedAt = new Date("2026-10-12T09:00:00Z");
  for (const [key, value] of Object.entries(fields)) {
    item[key] = value;
  }
  return item;
}

const project = record(Project, { _id: PROJECT_ID, name: "Acme Production" });

// What every rule's JSON holds, whatever it does.
const RULE = {
  filterCondition: "All",
  filters: [],
  shouldCreateNewChannel: false,
  shouldPostToExistingChannel: true,
  inviteTeamsToNewChannel: [],
  inviteUsersToNewChannel: [],
  shouldInviteOwnersToNewChannel: false,
  shouldAutomaticallyInviteOnCallUsersToNewChannel: false,
  archiveChannelAutomatically: false,
};

function rule(number, eventType, name, json) {
  return record(WorkspaceNotificationRule, {
    _id: `90000000-0000-4000-8000-000000000c0${number}`,
    projectId: new ObjectID(PROJECT_ID),
    name,
    eventType,
    workspaceType: WorkspaceType.Slack,
    notificationRule: {
      _type: `${eventType.replace(/ /g, "")}NotificationRule`,
      ...RULE,
      ...json,
    },
  });
}

const TABLES = {
  Project: [project],
  WorkspaceProjectAuthToken: [
    record(WorkspaceProjectAuthToken, {
      _id: "20000000-0000-4000-8000-0000000000b1",
      workspaceType: WorkspaceType.Slack,
    }),
  ],
  // A rule for each of the three answers, the last one's name a long one.
  WorkspaceNotificationRule: [
    rule(1, NotificationRuleEventType.Incident, "Incident rooms", {
      existingChannelNames: "incidents",
      shouldCreateNewChannel: true,
      shouldInviteOwnersToNewChannel: true,
    }),
    rule(2, NotificationRuleEventType.Incident, "Leadership", {
      existingChannelNames: "leadership",
      updatesToPost: [
        "ResolvedAndReopened",
        "SeverityChanges",
        "PublicNotes",
        "Postmortem",
      ],
      descriptionToPost: "FirstLines",
    }),
    rule(
      3,
      NotificationRuleEventType.Incident,
      "Customer support and account managers for the payments platform",
      {
        existingChannelNames: "customer-support, account-managers",
        descriptionToPost: "None",
      },
    ),
    rule(4, NotificationRuleEventType.Monitor, "Every monitor", {
      existingChannelNames: "monitoring",
    }),
  ],
  IncidentSeverity: [
    record(IncidentSeverity, {
      _id: "50000000-0000-4000-8000-0000000000e1",
      name: "Critical",
      color: new Color("#dc2626"),
      order: 1,
      isArchived: false,
    }),
  ],
  IncidentState: [
    record(IncidentState, {
      _id: "51000000-0000-4000-8000-0000000000e1",
      name: "Identified",
      color: new Color("#dc2626"),
      order: 1,
      isArchived: false,
    }),
  ],
  Monitor: [
    record(Monitor, {
      _id: "70000000-0000-4000-8000-000000000a01",
      name: "Checkout API",
      isArchived: false,
    }),
  ],
  MonitorStatus: [
    record(MonitorStatus, {
      _id: "71000000-0000-4000-8000-000000000a01",
      name: "Operational",
      color: new Color("#16a34a"),
      priority: 1,
      isArchived: false,
    }),
  ],
};

// Read by the page, and empty in this project.
const EMPTY_TABLES = [
  "AlertSeverity",
  "AlertState",
  "Label",
  "OnCallDutyPolicy",
  "OnCallDutyPolicySchedule",
  "ScheduledMaintenanceState",
  "Team",
  "TeamMember",
  "User",
  "VideoCallConnection",
  "WorkspaceNotificationRuleOwningTeam",
  "WorkspaceNotificationSummary",
];

// ---- the API -----------------------------------------------------------------

function tableName(modelType) {
  return String(new modelType().tableName);
}

function idOf(value) {
  return value ? value.toString().toLowerCase() : "";
}

function rowsOf(modelType, query) {
  const name = tableName(modelType);

  if (!TABLES[name]) {
    if (!EMPTY_TABLES.includes(name)) {
      window.__fixture.unhandled.push(`list ${name}`);
    }
    return [];
  }

  // The page asks for the rules of one product and one chat workspace.
  return TABLES[name].filter((item) =>
    Object.entries(query || {}).every(
      ([key, value]) =>
        !["string", "boolean"].includes(typeof value) || item[key] === value,
    ),
  );
}

ModelAPI.getList = async (options) => {
  const rows = rowsOf(options.modelType, options.query);
  const skip = Number(options.skip || 0);
  const limit = Number(options.limit || 10);

  return {
    data: rows.slice(skip, skip + limit),
    count: rows.length,
    skip,
    limit,
  };
};
ModelAPI.count = async (options) =>
  rowsOf(options.modelType, options.query).length;
ModelAPI.getCount = ModelAPI.count;
ModelAPI.getItem = async (options) =>
  rowsOf(options.modelType).find(
    (item) => idOf(item._id) === idOf(options.id),
  ) || null;

// A rule made or edited in the form: recorded as it is sent, and kept.
ModelAPI.createOrUpdate = async (options) => {
  const name = tableName(options.modelType);
  const sent = BaseModel.toJSON(options.model, options.modelType);
  const id = idOf(options.model._id);
  const known = rowsOf(options.modelType).find((item) => idOf(item._id) === id);

  if (known) {
    window.__fixture.updates.push({ model: name, id, data: sent });
    Object.assign(known, {
      name: options.model.name,
      notificationRule: options.model.notificationRule,
    });
  } else {
    window.__fixture.creates.push({ model: name, data: sent });
    TABLES[name].push(
      record(options.modelType, {
        _id: `90000000-0000-4000-8000-000000000d0${window.__fixture.creates.length}`,
        name: options.model.name,
        eventType: options.model.eventType,
        workspaceType: options.model.workspaceType,
        notificationRule: options.model.notificationRule,
      }),
    );
  }

  return new HTTPResponse(200, sent, {});
};
ModelAPI.create = ModelAPI.createOrUpdate;

const ANSWERS = {
  // The project's own number prefixes, which name the channel in the preview.
  "/workspace-notification-rule/number-prefixes": {
    numberPrefixes: { Incident: "INC-" },
  },
  // The connected Slack is one workspace, so a rule picks none.
  "/slack/workspaces": {
    isOrganization: false,
    isInOrganization: false,
    organizationName: "",
    workspaces: [],
    defaultWorkspaceId: null,
  },
  "/shared-names/WorkspaceNotificationRule": { groups: [] },
};

function answer(method) {
  return async (options) => {
    const path = new URL(options.url.toString(), window.location.origin)
      .pathname;
    const known = Object.keys(ANSWERS).find((end) => path.endsWith(end));

    if (!known) {
      window.__fixture.unhandled.push(`${method} ${path}`);
    }

    return new HTTPResponse(200, known ? ANSWERS[known] : {}, {});
  };
}

API.get = answer("GET");
API.post = answer("POST");

// ---- the reader's language -----------------------------------------------------

/*
 * English, the fallback, is in the bundle; each other language is a chunk of
 * its own, as the Dashboard loads a locale (SuiteHelpers/FixtureLocales.js).
 */
const LOCALE_LOADERS = {
  de: () => {
    return import("../../../App/FeatureSet/Dashboard/src/Locales/de.json");
  },
  ja: () => {
    return import("../../../App/FeatureSet/Dashboard/src/Locales/ja.json");
  },
  fa: () => {
    return import("../../../App/FeatureSet/Dashboard/src/Locales/fa.json");
  },
};

// Dates, <html lang> and <html dir> follow the language, as production's do.
followLanguageForDates(i18next);
followLanguageForPage(i18next);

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

// ---- the page --------------------------------------------------------------------

const SlackPage = isMonitors ? MonitorsSlackPage : IncidentsSlackPage;

// The Dashboard's frame: the page beside its side menu, as wide as people see it.
function Shell() {
  Navigation.setNavigateHook(useNavigate());
  Navigation.setLocation(useLocation());
  Navigation.setParams(useParams());

  return (
    <Page
      title={isMonitors ? "Monitors" : "Incidents"}
      breadcrumbLinks={[]}
      sideMenu={
        <SideMenu
          sections={[
            {
              title: "Workspace",
              items: [
                {
                  link: {
                    title: "Slack",
                    to: new Route(window.location.pathname),
                  },
                  icon: IconProp.Slack,
                },
              ],
            },
          ]}
        />
      }
    >
      <SlackPage
        pageRoute={Navigation.getCurrentRoute()}
        currentProject={project}
        hasPaymentMethod={true}
      />
    </Page>
  );
}

const product = isMonitors ? "monitors" : "incidents";
const target = `/dashboard/${PROJECT_ID}/${product}/workspace-connection-slack`;

if (window.location.pathname !== target) {
  window.history.replaceState(null, "", target + window.location.search);
}

/*
 * Navigates as the Dashboard does (its src/Index.tsx): each navigation renders
 * at once, not in a React transition (Tests/Ops/E2EFixtureRouters).
 */
createRoot(document.getElementById("root")).render(
  <BrowserRouter useTransitions={false}>
    <Routes>
      <PageRoute
        path="/dashboard/:projectId/:product/workspace-connection-slack"
        element={<Shell />}
      />
    </Routes>
  </BrowserRouter>,
);
