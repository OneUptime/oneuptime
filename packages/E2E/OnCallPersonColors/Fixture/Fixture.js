/*
 * Offline fixture for the colours the on-call screens draw people in
 * (#13789): "four of the five people on my rotation are the same green". And
 * for what an override added on a schedule changes (#16273), on the same
 * pages. They are the production ones from this branch - a schedule's Layers
 * and Overrides pages, its Overview, and the Schedule Timeline - with only
 * the ModelAPI / API data boundary and the signed-in user's permissions
 * replaced.
 *
 * The project:
 *
 *   Primary on-call   one layer, a daily rotation of Alice Archer, Bobby
 *                     Banks, Catherine Cole, David Dunn and Emory Evans, who
 *                     joined it in that order, a month apart. Their user ids
 *                     are ones a person's colour used to be hashed from into
 *                     the customer's colours: Alice, Catherine, David and
 *                     Emory one green (Lime 600), Bobby fuchsia.
 *   Payments on-call  one layer, a daily rotation of Frank Fisher and Grace
 *                     Green: two more people on the Schedule Timeline.
 *
 * Every layer hands over at 09:00 UTC; the spec pins the browser's clock to
 * Wednesday 9 December 2026, 10:00 UTC, so every run draws the same week.
 *
 * Steered by the query string:
 *   - theme=dark       dark mode (set before the bundle by server.js)
 *   - lang=de          the Dashboard's German words (fa: Persian, right to
 *                      left)
 *   - seed=overrides   Primary on-call is paged by two policies, one of a
 *                      long name, and an override of each kind changes who is
 *                      on call for it: its own, one policy's and a global one
 *
 * Recorded on window.__fixture: every read of a table or an address this
 * fixture does not model (`unhandled`; the specs fail on any), and what the
 * page saved (`saved`).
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
import ScheduleLayersPage from "../../../App/FeatureSet/Dashboard/src/Pages/OnCallDuty/OnCallDutySchedule/Layers";
import ScheduleOverridesPage from "../../../App/FeatureSet/Dashboard/src/Pages/OnCallDuty/OnCallDutySchedule/Overrides";
import ScheduleOverviewPage from "../../../App/FeatureSet/Dashboard/src/Pages/OnCallDuty/OnCallDutySchedule/Index";
import ScheduleSideMenu from "../../../App/FeatureSet/Dashboard/src/Pages/OnCallDuty/OnCallDutySchedule/SideMenu";
import ScheduleTimelinePage from "../../../App/FeatureSet/Dashboard/src/Pages/OnCallDuty/ScheduleTimeline";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Holiday from "Common/Models/DatabaseModels/Holiday";
import HolidayCalendar from "Common/Models/DatabaseModels/HolidayCalendar";
import Label from "Common/Models/DatabaseModels/Label";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyEscalationRuleSchedule from "Common/Models/DatabaseModels/OnCallDutyPolicyEscalationRuleSchedule";
import OnCallDutyPolicySchedule from "Common/Models/DatabaseModels/OnCallDutyPolicySchedule";
import OnCallDutyPolicyScheduleLayer from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleLayer";
import OnCallDutyPolicyScheduleLayerUser from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import OnCallDutyPolicyUserOverride from "Common/Models/DatabaseModels/OnCallDutyPolicyUserOverride";
import TableView from "Common/Models/DatabaseModels/TableView";
import Team from "Common/Models/DatabaseModels/Team";
import TeamMember from "Common/Models/DatabaseModels/TeamMember";
import User from "Common/Models/DatabaseModels/User";
import WorkspaceProjectAuthToken from "Common/Models/DatabaseModels/WorkspaceProjectAuthToken";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Includes from "Common/Types/BaseDatabase/Includes";
import IsNull from "Common/Types/BaseDatabase/IsNull";
import Email from "Common/Types/Email";
import EventInterval from "Common/Types/Events/EventInterval";
import Recurring from "Common/Types/Events/Recurring";
import Name from "Common/Types/Name";
import ObjectID from "Common/Types/ObjectID";
import RestrictionTimes, {
  RestrictionType,
} from "Common/Types/OnCallDutyPolicy/RestrictionTimes";
import { SCHEDULE_TIMELINE_ROUTE } from "Common/Types/OnCallDutyPolicy/ScheduleTimeline";
import Permission from "Common/Types/Permission";
import { getUsedByRelations } from "Common/Types/UsedBy/UsedBy";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import API from "Common/UI/Utils/API/API";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import UserUtil from "Common/UI/Utils/User";
import PermissionUtil from "Common/UI/Utils/Permission";
import Page from "Common/UI/Components/Page/Page";
import EN from "../../../App/FeatureSet/Dashboard/src/Locales/en.json";
import { localeResources } from "../../SuiteHelpers/FixtureLocales";

const PROJECT_ID = "10000000-0000-4000-8000-000000013789";

const params = new URLSearchParams(window.location.search);
const language = ["de", "fa"].includes(params.get("lang"))
  ? params.get("lang")
  : "en";
const hasOverrides = params.get("seed") === "overrides";

window.__fixture = {
  unhandled: [],
  saved: [],
};

// ---- who is signed in -------------------------------------------------------

const HELD = [Permission.ProjectOwner];

UserUtil.isMasterAdmin = () => false;
UserUtil.getUserId = () => new ObjectID("20000000-0000-4000-8000-000000013789");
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

const DAY = 24 * 60 * 60 * 1000;

// Every layer has handed over at 09:00 UTC each day since this Monday.
const ROTATION_START = new Date("2026-11-02T09:00:00.000Z");

function record(ModelType, fields) {
  const item = new ModelType();
  item._id = fields._id;
  item.id = new ObjectID(fields._id);
  item.createdAt = new Date("2026-10-10T09:00:00Z");
  item.updatedAt = new Date("2026-10-12T09:00:00Z");
  for (const [key, value] of Object.entries(fields)) {
    if (value !== undefined) {
      item[key] = value;
    }
  }
  return item;
}

function person(id, name) {
  return record(User, {
    _id: id,
    name: new Name(name),
    email: new Email(`${name.split(" ")[0].toLowerCase()}@example.com`),
  });
}

/*
 * Ids a person's colour used to be hashed from into the customer's colours:
 * the old rule put Alice, Catherine, David and Emory in Lime 600 and Bobby
 * in Fuchsia 500.
 */
const ALICE = person("30000000-0000-4000-8000-000000000003", "Alice Archer");
const BOBBY = person("30000000-0000-4000-8000-000000000008", "Bobby Banks");
const CATHERINE = person(
  "30000000-0000-4000-8000-00000000000e",
  "Catherine Cole",
);
const DAVID = person("30000000-0000-4000-8000-000000000012", "David Dunn");
const EMORY = person("30000000-0000-4000-8000-00000000002c", "Emory Evans");
const FRANK = person("30000000-0000-4000-8000-000000000001", "Frank Fisher");
const GRACE = person("30000000-0000-4000-8000-000000000004", "Grace Green");

function schedule(id, name, description) {
  return record(OnCallDutyPolicySchedule, {
    _id: id,
    projectId: new ObjectID(PROJECT_ID),
    name: name,
    description: description,
    labels: [],
    coversOnlyActiveHours: false,
    // UTC's own time in December, so a hand-off reads 09:00 everywhere.
    timezone: "Europe/London",
  });
}

const PRIMARY = schedule(
  "50000000-0000-4000-8000-000000000001",
  "Primary on-call",
  "Production, around the clock.",
);
const PAYMENTS = schedule(
  "50000000-0000-4000-8000-000000000002",
  "Payments on-call",
  "Card and wallet payments.",
);

function dailyRotation() {
  return Recurring.fromJSON({
    _type: "Recurring",
    value: {
      intervalType: EventInterval.Day,
      intervalCount: { _type: "PositiveNumber", value: 1 },
    },
  });
}

function aroundTheClock() {
  const restrictionTimes = new RestrictionTimes();
  restrictionTimes.restictionType = RestrictionType.None;
  restrictionTimes.dayRestrictionTimes = null;
  return restrictionTimes;
}

function layer(id, onSchedule, name) {
  return record(OnCallDutyPolicyScheduleLayer, {
    _id: id,
    projectId: new ObjectID(PROJECT_ID),
    onCallDutyPolicyScheduleId: new ObjectID(onSchedule._id),
    order: 1,
    name: name,
    description: "Each person is on call for a day.",
    startsAt: ROTATION_START,
    handOffTime: ROTATION_START,
    rotation: dailyRotation(),
    restrictionTimes: aroundTheClock(),
  });
}

const PRIMARY_LAYER = layer(
  "60000000-0000-4000-8000-000000000001",
  PRIMARY,
  "Daily rotation",
);
const PAYMENTS_LAYER = layer(
  "60000000-0000-4000-8000-000000000002",
  PAYMENTS,
  "Daily rotation",
);

// Who takes turns, in turn order, each joining a month after the one before.
const ROSTERS = [
  {
    schedule: PRIMARY,
    layer: PRIMARY_LAYER,
    people: [ALICE, BOBBY, CATHERINE, DAVID, EMORY],
  },
  { schedule: PAYMENTS, layer: PAYMENTS_LAYER, people: [FRANK, GRACE] },
];

const LAYER_USERS = ROSTERS.flatMap((roster, rosterIndex) => {
  return roster.people.map((somebody, index) => {
    return record(OnCallDutyPolicyScheduleLayerUser, {
      _id: `70000000-0000-4000-8000-0000000000${rosterIndex}${index}`,
      projectId: new ObjectID(PROJECT_ID),
      onCallDutyPolicyScheduleId: new ObjectID(roster.schedule._id),
      onCallDutyPolicyScheduleLayerId: new ObjectID(roster.layer._id),
      userId: new ObjectID(somebody._id),
      user: somebody,
      order: index + 1,
      createdAt: new Date(Date.UTC(2026, index, 5, 9, 0, rosterIndex)),
    });
  });
});

// Everyone is a member of the project, so no one reads "No longer a member".
const TEAM = record(Team, {
  _id: "40000000-0000-4000-8000-000000000001",
  projectId: new ObjectID(PROJECT_ID),
  name: "Everyone",
});

const MEMBERS = ROSTERS.flatMap((roster) => {
  return roster.people;
}).map((somebody, index) => {
  return record(TeamMember, {
    _id: `80000000-0000-4000-8000-0000000000${String(index).padStart(2, "0")}`,
    projectId: new ObjectID(PROJECT_ID),
    teamId: new ObjectID(TEAM._id),
    userId: new ObjectID(somebody._id),
    user: somebody,
    hasAcceptedInvitation: true,
  });
});

/*
 * What ?seed=overrides adds: the policies that page Primary on-call, and an
 * override of each kind. The person signed in is a member too, since Add
 * User Override starts with them away, and one name is long.
 */
const ME = person("20000000-0000-4000-8000-000000013789", "Olivia Owens");
const LONG_NAME = person(
  "30000000-0000-4000-8000-0000000000aa",
  "Maximiliana Featherstonehaugh-Wriothesley",
);

function policy(id, name) {
  return record(OnCallDutyPolicy, {
    _id: id,
    projectId: new ObjectID(PROJECT_ID),
    name: name,
  });
}

const PRODUCTION = policy(
  "90000000-0000-4000-8000-000000000001",
  "Production incidents",
);
const CHECKOUT = policy(
  "90000000-0000-4000-8000-000000000002",
  "Checkout and card payments, Europe and North America",
);

function override(id, away, cover, startsAt, endsAt, scope) {
  return record(OnCallDutyPolicyUserOverride, {
    _id: id,
    projectId: new ObjectID(PROJECT_ID),
    overrideUserId: new ObjectID(away._id),
    overrideUser: away,
    routeAlertsToUserId: cover ? new ObjectID(cover._id) : undefined,
    routeAlertsToUser: cover || undefined,
    startsAt: new Date(startsAt),
    endsAt: new Date(endsAt),
    ...scope,
  });
}

if (hasOverrides) {
  for (const somebody of [ME, LONG_NAME]) {
    MEMBERS.push(
      record(TeamMember, {
        _id: `80000000-0000-4000-8000-0000000000${MEMBERS.length}`,
        projectId: new ObjectID(PROJECT_ID),
        teamId: new ObjectID(TEAM._id),
        userId: new ObjectID(somebody._id),
        user: somebody,
        hasAcceptedInvitation: true,
      }),
    );
  }
}

const PAGED_BY = hasOverrides
  ? [PRODUCTION, CHECKOUT].map((paging, index) => {
      return record(OnCallDutyPolicyEscalationRuleSchedule, {
        _id: `a0000000-0000-4000-8000-00000000000${index}`,
        projectId: new ObjectID(PROJECT_ID),
        onCallDutyPolicyId: new ObjectID(paging._id),
        onCallDutyPolicy: paging,
        onCallDutyPolicyScheduleId: new ObjectID(PRIMARY._id),
      });
    })
  : [];

const OVERRIDES = hasOverrides
  ? [
      // Under way: Catherine's turn on Primary on-call today, for this schedule alone.
      override(
        "b0000000-0000-4000-8000-000000000001",
        CATHERINE,
        LONG_NAME,
        "2026-12-09T08:00:00.000Z",
        "2026-12-10T09:00:00.000Z",
        { onCallDutyPolicyScheduleId: new ObjectID(PRIMARY._id) },
      ),
      // David is away the week after, whatever pages him, with nobody named to cover.
      override(
        "b0000000-0000-4000-8000-000000000002",
        DAVID,
        null,
        "2026-12-14T09:00:00.000Z",
        "2026-12-18T17:00:00.000Z",
        {},
      ),
      // Grace covers for Emory on what one policy pages.
      override(
        "b0000000-0000-4000-8000-000000000003",
        EMORY,
        GRACE,
        "2026-12-11T09:00:00.000Z",
        "2026-12-12T09:00:00.000Z",
        {
          onCallDutyPolicyId: new ObjectID(CHECKOUT._id),
          onCallDutyPolicy: CHECKOUT,
        },
      ),
    ]
  : [];

const TABLES = {
  OnCallDutyPolicy: hasOverrides ? [PRODUCTION, CHECKOUT] : [],
  OnCallDutyPolicySchedule: [PRIMARY, PAYMENTS],
  OnCallDutyPolicyScheduleLayer: [PRIMARY_LAYER, PAYMENTS_LAYER],
  OnCallDutyPolicyScheduleLayerUser: LAYER_USERS,
  // No time away and no policy that pages these schedules, unless seeded.
  OnCallDutyPolicyUserOverride: OVERRIDES,
  OnCallDutyPolicyEscalationRuleSchedule: PAGED_BY,
  // No holiday calendar.
  HolidayCalendar: [],
  Holiday: [],
  Team: [TEAM],
  TeamMember: MEMBERS,
  // No labels, saved views or chat workspaces.
  Label: [],
  TableView: [],
  WorkspaceProjectAuthToken: [],
};

// The tables read by name: a read of any other is unhandled.
const MODELLED = [
  OnCallDutyPolicy,
  OnCallDutyPolicySchedule,
  OnCallDutyPolicyScheduleLayer,
  OnCallDutyPolicyScheduleLayerUser,
  OnCallDutyPolicyUserOverride,
  OnCallDutyPolicyEscalationRuleSchedule,
  HolidayCalendar,
  Holiday,
  Team,
  TeamMember,
  Label,
  TableView,
  WorkspaceProjectAuthToken,
].map((modelType) => tableName(modelType));

function tableName(modelType) {
  try {
    return String(new modelType().tableName);
  } catch {
    return "unknown";
  }
}

function idOf(value) {
  if (!value) {
    return "";
  }
  if (typeof value === "object" && value._id) {
    return String(value._id).toLowerCase();
  }
  return value.toString().toLowerCase();
}

/*
 * What a query asks a row to hold, where it asks for one id or value. Of
 * nothing there, or of one of several ids, rowsFor asks the row itself, and
 * everything else a query asks (a search, a time) is answered with every row,
 * which is all the pages here need.
 */
function wanted(value) {
  if (value instanceof ObjectID || typeof value === "string") {
    return idOf(value);
  }
  if (typeof value === "boolean" || typeof value === "number") {
    return value;
  }
  return undefined;
}

function rowsFor(name, query) {
  return (TABLES[name] || []).filter((row) => {
    for (const [key, value] of Object.entries(query || {})) {
      if (value instanceof IsNull && row[key]) {
        return false;
      }

      if (
        value instanceof Includes &&
        !value.values.map((id) => idOf(id)).includes(idOf(row[key]))
      ) {
        return false;
      }

      const asked = wanted(value);

      if (asked === undefined || key.startsWith("_")) {
        continue;
      }

      const held = typeof asked === "string" ? idOf(row[key]) : row[key];

      if (held !== asked) {
        return false;
      }
    }

    return true;
  });
}

// A record as a fresh read gives it: never the instance the page drew before.
function copyOf(item, modelType) {
  return BaseModel.fromJSONObject(BaseModel.toJSON(item, modelType), modelType);
}

ModelAPI.getList = async (options) => {
  const modelType = options.modelType;
  const name = tableName(modelType);

  if (!MODELLED.includes(name)) {
    window.__fixture.unhandled.push({ kind: "getList", model: name });
    return { data: [], count: 0, skip: 0, limit: 10 };
  }

  const items = rowsFor(name, options.query).map((item) => {
    return copyOf(item, modelType);
  });
  const skip = Number(options.skip || 0);
  const limit = Number(options.limit || 10);

  return {
    data: items.slice(skip, skip + limit),
    count: items.length,
    skip,
    limit,
  };
};

ModelAPI.count = async (options) => {
  const name = tableName(options.modelType);

  if (!MODELLED.includes(name)) {
    window.__fixture.unhandled.push({ kind: "count", model: name });
    return 0;
  }

  return rowsFor(name, options.query).length;
};
ModelAPI.getCount = ModelAPI.count;

// A schedule read by its id: its Overview's details and Final Schedule.
ModelAPI.getItem = async (options) => {
  const modelType = options.modelType;
  const name = tableName(modelType);

  if (!MODELLED.includes(name)) {
    window.__fixture.unhandled.push({ kind: "getItem", model: name });
    return null;
  }

  const found = (TABLES[name] || []).find((item) => {
    return idOf(item._id) === idOf(options.id);
  });

  return found ? copyOf(found, modelType) : null;
};

// An override saved, as the server keeps one: with the people it names.
ModelAPI.createOrUpdate = async ({ model, modelType }) => {
  const memberOf = (id) => {
    return MEMBERS.find((member) => {
      return id && idOf(member.userId) === idOf(id);
    })?.user;
  };

  model._id = `b0000000-0000-4000-8000-0000000000${10 + OVERRIDES.length}`;
  model.overrideUser = memberOf(model.overrideUserId);
  model.routeAlertsToUser = memberOf(model.routeAlertsToUserId);
  OVERRIDES.push(model);
  window.__fixture.saved.push(BaseModel.toJSON(model, modelType));
  return new HTTPResponse(200, BaseModel.toJSON(model, modelType), {});
};

// Who is on call from `start` to `end`, a shift a day, as the server expands a layer.
function shiftsOf(roster, start, end) {
  const shifts = [];
  const first = Math.floor((start.getTime() - ROTATION_START.getTime()) / DAY);

  for (let day = Math.max(first, 0); ; day++) {
    const from = new Date(ROTATION_START.getTime() + day * DAY);

    if (from.getTime() >= end.getTime()) {
      break;
    }

    const somebody = roster.people[day % roster.people.length];

    shifts.push({
      shiftKey: `${roster.layer._id}:${from.toISOString()}`,
      userId: somebody._id,
      userName: somebody.name.toString(),
      start: from.toISOString(),
      end: new Date(from.getTime() + DAY).toISOString(),
      layerId: roster.layer._id,
      layerName: roster.layer.name,
      override: null,
    });
  }

  return shifts;
}

// GET /on-call-schedule-timeline?from=&to=: every schedule, as the server expands it.
function timeline(url) {
  const query = new URL(url).searchParams;
  const from = new Date(query.get("from"));
  const to = new Date(query.get("to"));

  return {
    from: from.toISOString(),
    to: to.toISOString(),
    generatedAt: new Date().toISOString(),
    truncated: false,
    totalScheduleCount: ROSTERS.length,
    schedulesTruncated: false,
    schedules: ROSTERS.map((roster) => {
      return {
        scheduleId: roster.schedule._id,
        scheduleName: roster.schedule.name,
        scheduleTimezone: null,
        ownerTeamIds: [],
        isCurrentUserOnRoster: false,
        truncated: false,
        shifts: shiftsOf(roster, from, to),
      };
    }),
    teams: [],
  };
}

// GET /used-by/on-call-schedule/:id: nothing pages these schedules yet.
function usedBy(url) {
  const parts = String(url).split("/used-by/")[1].split("?")[0].split("/");

  return {
    recordKind: parts[0],
    recordId: parts[1],
    groups: getUsedByRelations(parts[0]).map((description) => {
      return {
        relation: description.relation,
        rowKind: description.rowKind,
        count: 0,
        hiddenCount: 0,
        rows: [],
      };
    }),
  };
}

API.get = async (options) => {
  const url = String(options && options.url);

  if (url.includes(SCHEDULE_TIMELINE_ROUTE)) {
    return new HTTPResponse(200, timeline(url), {});
  }

  if (url.includes("/used-by/")) {
    return new HTTPResponse(200, usedBy(url), {});
  }

  /*
   * The Overview's calendar-feed links, yours and the schedule's: nobody has
   * made one yet, which the server answers with a 404.
   */
  if (
    url.includes("/on-call-calendar/feed/current") ||
    url.includes("/on-call-calendar/schedule-feed/")
  ) {
    return new HTTPErrorResponse(404, { message: "Not found" }, {});
  }

  // The project's products, as the server answers a project with all on.
  if (url.includes("/project-products")) {
    return new HTTPResponse(200, {}, {});
  }

  window.__fixture.unhandled.push({ kind: "api", url: url });
  return new HTTPResponse(200, {}, {});
};
API.post = async (options) => {
  window.__fixture.unhandled.push({
    kind: "api",
    url: String(options && options.url),
  });
  return new HTTPResponse(200, {}, {});
};

// The other languages ?lang= draws, each in a chunk of its own (FixtureLocales.js).
const LOCALE_LOADERS = {
  de: () => {
    return import("../../../App/FeatureSet/Dashboard/src/Locales/de.json");
  },
  fa: () => {
    return import("../../../App/FeatureSet/Dashboard/src/Locales/fa.json");
  },
};

/*
 * The Dashboard looks every string up by its English text, so the
 * separators i18next reads in a key (the "." and ":" of a sentence) are
 * turned off, as the Dashboard's own setup does.
 */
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
// Dates in the reader's language, as Utils/i18n.ts sets them.
followLanguageForDates(i18next);
document.documentElement.lang = language;
document.documentElement.dir = language === "fa" ? "rtl" : "ltr";

function useDashboardNavigation() {
  Navigation.setNavigateHook(useNavigate());
  Navigation.setLocation(useLocation());
  Navigation.setParams(useParams());
}

// A schedule's Layers page: its layer cards and, under them, the Final Schedule.
function LayersShell() {
  useDashboardNavigation();

  return (
    <Page title="Layers" breadcrumbLinks={[]}>
      <ScheduleLayersPage
        pageRoute={Navigation.getCurrentRoute()}
        currentProject={null}
        hasPaymentMethod={true}
      />
    </Page>
  );
}

// A schedule's Overrides page, as wide as the schedule's side menu leaves it.
function OverridesShell() {
  useDashboardNavigation();
  const { id } = useParams();

  return (
    <Page
      title="Overrides"
      breadcrumbLinks={[]}
      sideMenu={<ScheduleSideMenu modelId={new ObjectID(id)} />}
    >
      <ScheduleOverridesPage
        pageRoute={Navigation.getCurrentRoute()}
        currentProject={null}
        hasPaymentMethod={true}
      />
    </Page>
  );
}

// A schedule's Overview: its details and its Final Schedule.
function OverviewShell() {
  useDashboardNavigation();

  return (
    <Page title="On-Call Schedule" breadcrumbLinks={[]}>
      <ScheduleOverviewPage
        pageRoute={Navigation.getCurrentRoute()}
        currentProject={null}
        hasPaymentMethod={true}
      />
    </Page>
  );
}

// The Schedule Timeline: every schedule, a row each.
function TimelineShell() {
  useDashboardNavigation();

  return (
    <Page title="Schedule Timeline" breadcrumbLinks={[]}>
      <ScheduleTimelinePage
        pageRoute={Navigation.getCurrentRoute()}
        currentProject={null}
        hasPaymentMethod={true}
      />
    </Page>
  );
}

const ON_CALL = `/dashboard/${PROJECT_ID}/on-call-duty`;

if (!window.location.pathname.startsWith(ON_CALL)) {
  window.history.replaceState(
    null,
    "",
    `${ON_CALL}/schedules/${PRIMARY._id}/layers${window.location.search}`,
  );
}

/*
 * Navigates as the Dashboard does (its src/Index.tsx): each navigation renders
 * at once, not in a React transition (Tests/Ops/E2EFixtureRouters).
 */
createRoot(document.getElementById("root")).render(
  <BrowserRouter useTransitions={false}>
    <Routes>
      <PageRoute
        path="/dashboard/:projectId/on-call-duty/schedules/:id/layers"
        element={<LayersShell />}
      />
      <PageRoute
        path="/dashboard/:projectId/on-call-duty/schedules/:id/overrides"
        element={<OverridesShell />}
      />
      <PageRoute
        path="/dashboard/:projectId/on-call-duty/schedules/:id"
        element={<OverviewShell />}
      />
      <PageRoute
        path="/dashboard/:projectId/on-call-duty/schedule-timeline"
        element={<TimelineShell />}
      />
    </Routes>
  </BrowserRouter>,
);
