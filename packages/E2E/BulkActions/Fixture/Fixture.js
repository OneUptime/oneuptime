/*
 * Offline fixture for the bulk actions the table audit added through the
 * shared bulk switch (Common/UI/Components/BulkUpdate/BulkSwitchActions):
 * Enable and Disable on the Workflows and Monitors lists, and Unsubscribe on
 * a status page's Email Subscribers - and for the Admin Dashboard's
 * Enterprise Licenses list, its row Delete and its bulk Change Expiry Date
 * and Delete. And for the runs that go through the shared bulk runner and
 * its progress dialog (fu-bulk-actions): the Admin Dashboard's Users list's
 * Require Two Factor Auth and Add to Project, and a status page's Add in
 * Bulk. And a workflow that is failing (#14848), in the Workflows list and on
 * its own page.
 *
 * Only the ModelAPI/API data boundary and the synthetic user's permission
 * snapshot are replaced. The pages, their ModelTable (the bulk bar, the
 * confirmation, the result) and the dialogs are the production ones from
 * this branch.
 *
 * Steered by the query string:
 *   - page=workflows    the Workflows list (the default)
 *   - page=workflow     one workflow's own page (under /workflows/<id>)
 *   - page=monitors     the Monitors list, whose Enable and Disable write
 *                       Disable Monitoring the other way round
 *   - page=subscribers  a status page's Email Subscribers
 *   - page=licenses     the Admin Dashboard's Enterprise Licenses (served
 *                       under /admin/, with billing on, as OneUptime Cloud
 *                       runs it); a master admin is signed in
 *   - page=license      one Enterprise license's page in the Admin
 *                       Dashboard (under /admin/, billing on): its customer
 *                       access card and customer activity (#13779), whose
 *                       Send License Email and Revoke Page Links posts are
 *                       recorded on `window.__fixture.posts`
 *   - page=users        the Admin Dashboard's Users list (under /admin/),
 *                       whose Require Two Factor Auth posts to each user's
 *                       set-two-factor-auth-required and whose Add to Project
 *                       creates a team membership each
 *   - role=viewer       a member who may read the lists but not change them
 *                       (Viewer); the default is a project owner
 *   - refuse=<ids>      records (comma-separated ids) whose update or delete
 *                       the server refuses, as it refuses one the member's
 *                       label-scoped permission does not cover
 *   - lang=de|ja|fa     the Dashboard's (or the Admin Dashboard's) German,
 *                       Japanese or Persian words (Persian right to left)
 *   - theme=dark        dark mode (read by server.js's page)
 *   - failing=1         runs of some of the workflows fail: one that is on,
 *                       one with a long name, and one that was turned off
 *                       since
 *   - hold=1            every create and two-factor post waits until the
 *                       spec lets it through (window.__fixture.releaseAll),
 *                       so a run can be seen, and stopped, while it goes on
 *
 * Every update is recorded on `window.__fixture.updates`, every delete on
 * `window.__fixture.deletes`, every create on `window.__fixture.creates`
 * and every two-factor post on `window.__fixture.posts` - with the most of
 * each in flight at once (`window.__fixture.highWater`) - so the specs
 * check what the page sent as well as what it drew.
 */
import "Common/UI/Styles/Theme.css";
import React from "react";
import { createRoot } from "react-dom/client";
import {
  BrowserRouter,
  useLocation,
  useNavigate,
  useParams,
} from "react-router-dom";
import i18next from "i18next";
import { followLanguageForDates } from "Common/UI/Utils/DateDisplayLanguage";
import { initReactI18next } from "react-i18next";
import WorkflowsPage from "../../../App/FeatureSet/Dashboard/src/Pages/Workflow/Workflows";
import WorkflowPage from "../../../App/FeatureSet/Dashboard/src/Pages/Workflow/View/Index";
import MonitorsPage from "../../../App/FeatureSet/Dashboard/src/Pages/Monitor/Monitors";
import StatusPageSubscribersPage from "../../../App/FeatureSet/Dashboard/src/Pages/StatusPages/View/Subscribers";
// The Admin Dashboard's shell, which renders the Enterprise screen where it is.
import EnterpriseLicensesPage from "../../../App/FeatureSet/AdminDashboard/src/Pages/EnterpriseLicenses/Index";
import EnterpriseLicenseViewPage from "../../../App/FeatureSet/AdminDashboard/src/Pages/EnterpriseLicenses/View/Index";
import AdminUsersPage from "../../../App/FeatureSet/AdminDashboard/src/Pages/Users/Index";
import Workflow from "Common/Models/DatabaseModels/Workflow";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import StatusPageSubscriber from "Common/Models/DatabaseModels/StatusPageSubscriber";
import EnterpriseLicense from "Common/Models/DatabaseModels/EnterpriseLicense";
import EnterpriseLicenseActivity from "Common/Models/DatabaseModels/EnterpriseLicenseActivity";
import EnterpriseLicenseInstance from "Common/Models/DatabaseModels/EnterpriseLicenseInstance";
import EnterpriseLicenseActivityType from "Common/Types/EnterpriseLicense/EnterpriseLicenseActivityType";
import EnterpriseLicenseEmailDelivery from "Common/Types/EnterpriseLicense/EnterpriseLicenseEmailDelivery";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import UserModel from "Common/Models/DatabaseModels/User";
import Project from "Common/Models/DatabaseModels/Project";
import Team from "Common/Models/DatabaseModels/Team";
import MonitorType from "Common/Types/Monitor/MonitorType";
import Color from "Common/Types/Color";
import Email from "Common/Types/Email";
import ObjectID from "Common/Types/ObjectID";
import Permission from "Common/Types/Permission";
import MultiSearch from "Common/Types/BaseDatabase/MultiSearch";
import GreaterThan from "Common/Types/BaseDatabase/GreaterThan";
import LessThanOrEqual from "Common/Types/BaseDatabase/LessThanOrEqual";
import NotEqual from "Common/Types/BaseDatabase/NotEqual";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import API from "Common/UI/Utils/API/API";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import User from "Common/UI/Utils/User";
import PermissionUtil from "Common/UI/Utils/Permission";
import EN from "../../../App/FeatureSet/Dashboard/src/Locales/en.json";
import { localeResources } from "../../SuiteHelpers/FixtureLocales";
import ADMIN_EN from "../../../App/FeatureSet/AdminDashboard/src/Locales/en.json";
import ADMIN_DE from "../../../App/FeatureSet/AdminDashboard/src/Locales/de.json";
import ADMIN_JA from "../../../App/FeatureSet/AdminDashboard/src/Locales/ja.json";
import ADMIN_FA from "../../../App/FeatureSet/AdminDashboard/src/Locales/fa.json";

const PROJECT_ID = "10000000-0000-4000-8000-000000000001";
const USER_ID = "80000000-0000-4000-8000-000000000001";
const STATUS_PAGE_ID = "30000000-0000-4000-8000-000000000001";
const params = new URLSearchParams(window.location.search);
const page = params.get("page") || "workflows";
const isAdmin = ["licenses", "license", "users"].includes(page);
const isHeld = params.get("hold") === "1";
const role = params.get("role") || "owner";
const refused = (params.get("refuse") || "")
  .split(",")
  .map((id) => {
    return id.trim().toLowerCase();
  })
  .filter(Boolean);
const language = ["de", "ja", "fa"].includes(params.get("lang"))
  ? params.get("lang")
  : "en";

/*
 * The server's words when a label-scoped permission does not cover the row,
 * by what is refused.
 */
const REFUSALS = {
  Workflow:
    "You do not have permission to update this Workflow. You need to have one of the following labels: Production.",
  Monitor:
    "You do not have permission to update this Monitor. You need to have one of the following labels: Production.",
  StatusPageSubscriber:
    "You do not have permission to update this Status Page Subscriber.",
  EnterpriseLicense: "Enterprise License not found.",
};

/*
 * The server's words when it refuses a create or a two-factor post: a
 * subscriber already on the page, a user already in the team, a user gone.
 */
const CREATE_REFUSALS = {
  StatusPageSubscriber: "You are already subscribed to this status page.",
  TeamMember:
    "This person has already been invited to this team, or is a member of it. If they have not joined yet, use Resend Invitation on their row to send their invitation email again.",
};
const TWO_FACTOR_REFUSAL = "User not found.";

function workflow(id, name, description, isEnabled) {
  const record = new Workflow();
  record._id = id;
  record.projectId = new ObjectID(PROJECT_ID);
  record.name = name;
  record.description = description;
  record.isEnabled = isEnabled;
  record.isArchived = false;
  record.labels = [];
  return record;
}

// Two that run and two that are off, as a project's list holds them.
const workflows = [
  workflow(
    "20000000-0000-4000-8000-000000000001",
    "Page the on-call team",
    "When a P1 incident is declared",
    true,
  ),
  workflow(
    "20000000-0000-4000-8000-000000000002",
    "Post incidents to Slack",
    "#incidents, for every new incident",
    true,
  ),
  workflow(
    "20000000-0000-4000-8000-000000000003",
    "Nightly cleanup",
    "Archives resolved alerts after 30 days",
    false,
  ),
  workflow(
    "20000000-0000-4000-8000-000000000004",
    "Sync to Jira",
    "Opens a ticket for each new incident",
    false,
  ),
];

if (params.get("failing") === "1") {
  const failingSince = new Date("2026-12-29T03:00:12.000Z");
  workflows.push(
    workflow(
      "20000000-0000-4000-8000-000000000005",
      "Copy every resolved incident with its postmortem and action items to the quality team's SharePoint",
      "Every night at 3 AM",
      true,
    ),
  );
  for (const failing of [workflows[0], workflows[2], workflows[4]]) {
    failing.failingSince = failingSince;
  }
}

function monitorStatus(id, name, color) {
  const status = new MonitorStatus();
  status._id = id;
  status.name = name;
  status.color = new Color(color);
  return status;
}

const OPERATIONAL = monitorStatus(
  "61000000-0000-4000-8000-000000000001",
  "Operational",
  "#10b981",
);

function monitor(id, name, description, monitorType, isDisabled) {
  const record = new Monitor();
  record._id = id;
  record.projectId = new ObjectID(PROJECT_ID);
  record.name = name;
  record.description = description;
  record.monitorType = monitorType;
  record.currentMonitorStatus = OPERATIONAL;
  record.currentMonitorStatusId = new ObjectID(OPERATIONAL._id);
  record.disableActiveMonitoring = isDisabled;
  record.labels = [];
  record.isArchived = false;
  return record;
}

const monitors = [
  monitor(
    "60000000-0000-4000-8000-000000000001",
    "Checkout API",
    "The payment path customers use",
    MonitorType.API,
    false,
  ),
  monitor(
    "60000000-0000-4000-8000-000000000002",
    "Marketing Website",
    "www, from three regions",
    MonitorType.Website,
    false,
  ),
  monitor(
    "60000000-0000-4000-8000-000000000003",
    "Legacy FTP",
    "Turned off while it is migrated",
    MonitorType.Ping,
    true,
  ),
];

const statusPage = new StatusPage();
statusPage._id = STATUS_PAGE_ID;
statusPage.projectId = new ObjectID(PROJECT_ID);
statusPage.name = "Production Status Page";
statusPage.enableEmailSubscribers = true;
statusPage.allowSubscribersToChooseResources = false;
statusPage.allowSubscribersToChooseEventTypes = false;

function subscriber(id, email, isUnsubscribed) {
  const record = new StatusPageSubscriber();
  record._id = id;
  record.projectId = new ObjectID(PROJECT_ID);
  record.statusPageId = new ObjectID(STATUS_PAGE_ID);
  record.subscriberEmail = new Email(email);
  record.isSubscriptionConfirmed = true;
  record.isUnsubscribed = isUnsubscribed;
  record.createdAt = new Date("2026-09-01T10:00:00.000Z");
  if (isUnsubscribed) {
    record.unsubscribedAt = new Date("2026-10-02T08:30:00.000Z");
  }
  return record;
}

const subscribers = [
  subscriber("70000000-0000-4000-8000-000000000001", "ops@example.com", false),
  subscriber(
    "70000000-0000-4000-8000-000000000002",
    "site03-all@example.com",
    false,
  ),
  subscriber(
    "70000000-0000-4000-8000-000000000003",
    "former.customer@example.com",
    true,
  ),
];

function license(id, companyName, keyStart, keyEnd, expiresAt, extra) {
  const record = new EnterpriseLicense();
  record._id = id;
  record.companyName = companyName;
  record.licenseKey = `${keyStart}${"0".repeat(56)}${keyEnd}`;
  record.expiresAt = new Date(expiresAt);
  record.isEvaluationLicense = Boolean(extra && extra.isEvaluationLicense);
  record.userLimit = (extra && extra.userLimit) || 50;
  record.currentUserCount = (extra && extra.currentUserCount) || 0;
  record.createdAt = new Date("2026-08-01T09:00:00.000Z");
  return record;
}

/*
 * The maintainer's screen: two expired evaluation licenses of one company,
 * the second issued when the first was not found, and a license in use.
 */
const licenses = [
  license(
    "6c1f0e2d-3b4a-4c5d-8e6f-7a8b9c0d1e01",
    "Netlock.hu",
    "da74",
    "7c7a",
    "2026-09-30T00:00:00.000Z",
    { isEvaluationLicense: true },
  ),
  license(
    "6c1f0e2d-3b4a-4c5d-8e6f-7a8b9c0d1e02",
    "Netlock.hu",
    "e639",
    "e1f4",
    "2026-09-30T00:00:00.000Z",
    { isEvaluationLicense: true },
  ),
  license(
    "6c1f0e2d-3b4a-4c5d-8e6f-7a8b9c0d1e03",
    "GovTech Singapore",
    "832c",
    "8915",
    "2099-10-09T00:00:00.000Z",
    { userLimit: 150, currentUserCount: 13 },
  ),
];

/*
 * A license's own page (page=license, #13779): a customer with two
 * contacts, told when the license was issued, two installations, and what
 * the customer was sent and did on their license page.
 */
const ACME_LICENSE_ID = "6c1f0e2d-3b4a-4c5d-8e6f-7a8b9c0d1e04";
const acmeLicense = license(
  ACME_LICENSE_ID,
  "Acme Corporation",
  "ou7k",
  "lb6d",
  "2027-07-13T00:00:00.000Z",
  { userLimit: 250, currentUserCount: 184 },
);
acmeLicense.email = new Email("it-ops@acme.com");
acmeLicense.otherContactEmails = "procurement@acme.com";
acmeLicense.isLicenseEmailPending = false;
acmeLicense.createdAt = new Date("2026-12-01T09:00:00.000Z");

if (page === "license") {
  licenses.push(acmeLicense);
}

function installation(id, host, oneuptimeVersion, userCount, lastReportedAt) {
  const record = new EnterpriseLicenseInstance();
  record._id = id;
  record.enterpriseLicenseId = new ObjectID(ACME_LICENSE_ID);
  record.instanceId = id;
  record.host = host;
  record.oneuptimeVersion = oneuptimeVersion;
  record.userCount = userCount;
  record.lastReportedAt = new Date(lastReportedAt);
  return record;
}

const installations = [
  installation(
    "6d000000-0000-4000-8000-000000000001",
    "status.acme.com",
    "18.7.0",
    152,
    "2026-12-11T06:00:00.000Z",
  ),
  installation(
    "6d000000-0000-4000-8000-000000000002",
    "oneuptime.staging.acme.com",
    "18.6.2",
    32,
    "2026-12-10T06:00:00.000Z",
  ),
];

function activity(id, activityType, at, extra) {
  const record = new EnterpriseLicenseActivity();
  record._id = id;
  record.enterpriseLicenseId = new ObjectID(ACME_LICENSE_ID);
  record.activityType = activityType;
  record.createdAt = new Date(at);
  Object.assign(record, extra || {});
  return record;
}

const activities = [
  activity(
    "6e000000-0000-4000-8000-000000000001",
    EnterpriseLicenseActivityType.LicenseEmail,
    "2026-12-01T09:01:00.000Z",
    {
      recipients: ["it-ops@acme.com", "procurement@acme.com"],
      deliveryStatus: EnterpriseLicenseEmailDelivery.Sent,
    },
  ),
  activity(
    "6e000000-0000-4000-8000-000000000002",
    EnterpriseLicenseActivityType.LicenseKeyShown,
    "2026-12-01T10:12:00.000Z",
    { actorEmail: new Email("it-ops@acme.com") },
  ),
  activity(
    "6e000000-0000-4000-8000-000000000003",
    EnterpriseLicenseActivityType.OfflineTokenIssued,
    "2026-12-02T14:30:00.000Z",
    {
      actorEmail: new Email("it-ops@acme.com"),
      instanceId: "6d000000-0000-4000-8000-000000000002",
    },
  ),
  activity(
    "6e000000-0000-4000-8000-000000000004",
    EnterpriseLicenseActivityType.PageLinkEmail,
    "2026-12-09T16:45:00.000Z",
    {
      recipients: ["procurement@acme.com"],
      deliveryStatus: EnterpriseLicenseEmailDelivery.Sent,
    },
  ),
];

const globalConfig = new GlobalConfig();
globalConfig._id = ObjectID.getZeroObjectID().toString();
globalConfig.enterpriseLicenseExpiryReminderDays = 30;

function user(id, name, email) {
  const record = new UserModel();
  record._id = id;
  record.name = name;
  record.email = new Email(email);
  record.isEmailVerified = true;
  record.lastActive = new Date("2026-11-01T09:00:00.000Z");
  record.createdAt = new Date("2026-06-01T09:00:00.000Z");
  return record;
}

// An installation's people: enough for a run to be watched as it goes.
const users = [
  ["Ada Lovelace", "ada@example.com"],
  ["Grace Hopper", "grace@example.com"],
  ["Alan Turing", "alan@example.com"],
  ["Katherine Johnson", "katherine@example.com"],
  ["Edsger Dijkstra", "edsger@example.com"],
  ["Barbara Liskov", "barbara@example.com"],
  ["Donald Knuth", "donald@example.com"],
  ["Margaret Hamilton", "margaret@example.com"],
].map(([name, email], index) => {
  return user(
    `81000000-0000-4000-8000-${String(index + 1).padStart(12, "0")}`,
    name,
    email,
  );
});

function project(id, name) {
  const record = new Project();
  record._id = id;
  record.name = name;
  return record;
}

const projects = [
  project("90000000-0000-4000-8000-000000000001", "Payments"),
  project("90000000-0000-4000-8000-000000000002", "Search"),
];

function team(id, projectId, name) {
  const record = new Team();
  record._id = id;
  record.projectId = new ObjectID(projectId);
  record.name = name;
  return record;
}

const teams = [
  team("91000000-0000-4000-8000-000000000001", projects[0]._id, "Members"),
  team("91000000-0000-4000-8000-000000000002", projects[0]._id, "Owners"),
  team("91000000-0000-4000-8000-000000000003", projects[1]._id, "Members"),
];

function serialize(value) {
  return JSON.parse(JSON.stringify(value || {}));
}

/*
 * A request held (?hold=1) waits on its own gate until the spec lets every
 * held request through: window.__fixture.releaseAll().
 */
const heldGates = [];

function waitIfHeld() {
  if (!isHeld) {
    return Promise.resolve();
  }

  return new Promise((resolve) => {
    heldGates.push(resolve);
  });
}

window.__fixture = {
  listRequests: [],
  updates: [],
  deletes: [],
  creates: [],
  posts: [],
  refused: [],
  inFlight: { creates: 0, posts: 0 },
  highWater: { creates: 0, posts: 0 },
  held: () => {
    return heldGates.length;
  },
  releaseAll: () => {
    heldGates.splice(0).forEach((resolve) => {
      resolve();
    });
  },
};

// What a request is doing while it runs: how many of its kind at once.
async function inFlight(kind, work) {
  window.__fixture.inFlight[kind] += 1;
  window.__fixture.highWater[kind] = Math.max(
    window.__fixture.highWater[kind],
    window.__fixture.inFlight[kind],
  );

  try {
    await waitIfHeld();
    return await work();
  } finally {
    window.__fixture.inFlight[kind] -= 1;
  }
}

function idOf(value) {
  return value ? value.toString().toLowerCase() : "";
}

function matchesQuery(record, query) {
  for (const [key, condition] of Object.entries(query || {})) {
    if (condition === undefined || condition === null || key === "projectId") {
      continue;
    }
    if (condition instanceof MultiSearch) {
      const needle = condition.value.toLowerCase();
      const hit = condition.fields.some((field) => {
        return String(record[field] || "")
          .toLowerCase()
          .includes(needle);
      });
      if (!hit) {
        return false;
      }
      continue;
    }
    if (typeof condition === "boolean") {
      if (Boolean(record[key]) !== condition) {
        return false;
      }
      continue;
    }
    if (condition instanceof LessThanOrEqual) {
      if (!(record[key] <= new Date(condition.value))) {
        return false;
      }
      continue;
    }
    if (condition instanceof GreaterThan) {
      if (!(record[key] > new Date(condition.value))) {
        return false;
      }
      continue;
    }
    if (condition instanceof NotEqual) {
      if (idOf(record[key]) === idOf(condition.value)) {
        return false;
      }
      continue;
    }
    // The record a row belongs to: a subscriber's status page.
    if (
      key.endsWith("Id") &&
      (condition instanceof ObjectID || typeof condition === "string")
    ) {
      if (idOf(record[key]) !== idOf(condition)) {
        return false;
      }
      continue;
    }
  }
  return true;
}

function sortRows(rows, sort) {
  const [field, order] = Object.entries(sort || {})[0] || [];
  if (!field) {
    return rows;
  }
  const direction = order === SortOrder.Descending ? -1 : 1;
  return [...rows].sort((first, second) => {
    return first[field] > second[field]
      ? direction
      : first[field] < second[field]
        ? -direction
        : 0;
  });
}

const RECORDS = {
  Workflow: workflows,
  Monitor: monitors,
  StatusPage: [statusPage],
  StatusPageSubscriber: subscribers,
  EnterpriseLicense: licenses,
  EnterpriseLicenseInstance: installations,
  EnterpriseLicenseActivity: activities,
  GlobalConfig: [globalConfig],
  User: users,
  Project: projects,
  Team: teams,
  TeamMember: [],
};

if (isAdmin) {
  // The Admin Dashboard's reader: a master admin, with no project roles.
  User.isMasterAdmin = () => {
    return true;
  };
  User.getUserId = () => {
    return new ObjectID(USER_ID);
  };
  PermissionUtil.getAllPermissions = () => {
    return [];
  };
  PermissionUtil.getProjectPermissions = () => {
    return null;
  };
  PermissionUtil.getGlobalPermissions = () => {
    return null;
  };
} else {
  /*
   * A project owner, or a Viewer: may read every list, may change none.
   * Not a master admin, so the gates read this snapshot as they do for
   * anyone.
   */
  const heldPermission =
    role === "viewer" ? Permission.Viewer : Permission.ProjectOwner;

  User.isMasterAdmin = () => {
    return false;
  };
  User.getUserId = () => {
    return new ObjectID(USER_ID);
  };
  PermissionUtil.getAllPermissions = () => {
    return [heldPermission];
  };
  PermissionUtil.getProjectPermissions = () => {
    return {
      _type: "UserTenantAccessPermission",
      projectId: new ObjectID(PROJECT_ID),
      permissions: [
        {
          _type: "UserPermission",
          permission: heldPermission,
          labelIds: [],
          isBlockPermission: false,
        },
      ],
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
  ModelAPI.getCommonHeaders = () => {
    return { tenantid: PROJECT_ID };
  };
}

function findRecord(tableName, id) {
  return (RECORDS[tableName] || []).find((record) => {
    return idOf(record._id) === idOf(id);
  });
}

ModelAPI.getItem = async (options) => {
  const tableName = new options.modelType().tableName;
  return findRecord(tableName, options.id) || null;
};

ModelAPI.getList = async (options) => {
  const tableName = new options.modelType().tableName;
  const skip = Number(options.skip || 0);
  const limit = Number(options.limit || 50);
  window.__fixture.listRequests.push({
    tableName,
    query: serialize(options.query),
    skip,
    limit,
  });

  const items = sortRows(
    (RECORDS[tableName] || []).filter((record) => {
      return matchesQuery(record, options.query);
    }),
    options.sort,
  );

  return {
    data: items.slice(skip, skip + limit),
    count: items.length,
    skip,
    limit,
  };
};

ModelAPI.getCount = async (options) => {
  const tableName = new options.modelType().tableName;
  return (RECORDS[tableName] || []).filter((record) => {
    return matchesQuery(record, options.query);
  }).length;
};

/*
 * How many records a table holds, as the server counts them: a product
 * list asks it once, to explain the product under its empty table while
 * the project has none (Components/ProductOnboarding).
 */
ModelAPI.count = async (options) => {
  return ModelAPI.getCount(options);
};

/*
 * One update by id, as the bulk actions send them: what was written is
 * recorded, and the record takes it, unless the server refuses it.
 */
ModelAPI.updateById = async (options) => {
  const tableName = new options.modelType().tableName;
  const id = idOf(options.id);

  window.__fixture.updates.push({
    tableName,
    id,
    data: serialize(options.data),
  });

  if (refused.includes(id)) {
    window.__fixture.refused.push(id);
    throw new Error(REFUSALS[tableName] || "Not allowed.");
  }

  const record = findRecord(tableName, id);

  if (!record) {
    throw new Error(`${tableName} not found.`);
  }

  for (const [key, value] of Object.entries(options.data || {})) {
    record[key] =
      key === "expiresAt" && value ? new Date(value.toString()) : value;
  }

  return {};
};

ModelAPI.deleteItem = async (options) => {
  const tableName = new options.modelType().tableName;
  const id = idOf(options.id);

  window.__fixture.deletes.push({ tableName, id });

  if (refused.includes(id)) {
    window.__fixture.refused.push(id);
    throw new Error(REFUSALS[tableName] || "Not allowed.");
  }

  const records = RECORDS[tableName] || [];
  const index = records.findIndex((record) => {
    return idOf(record._id) === id;
  });

  if (index === -1) {
    throw new Error(`${tableName} not found.`);
  }

  records.splice(index, 1);
};

/*
 * One create, as Add to Project and Add in Bulk send them: recorded, and
 * kept - unless the server refuses it (?refuse= holds the value it is
 * refused for: a subscriber's address or URL, a membership's user id).
 */
// A model's columns as text: an address, a URL and an id as written.
function plain(model) {
  const columns = {};

  for (const [key, value] of Object.entries(model || {})) {
    if (value === undefined || value === null || key.startsWith("_")) {
      continue;
    }

    if (typeof value === "function" || Array.isArray(value)) {
      continue;
    }

    const text = typeof value === "object" ? value.toString() : value;

    // A model's own bookkeeping, not a column it writes.
    if (text === "[object Object]") {
      continue;
    }

    columns[key] = text;
  }

  return columns;
}

ModelAPI.create = async (options) => {
  const tableName = new options.modelType().tableName;
  const data = plain(options.model);

  return await inFlight("creates", async () => {
    window.__fixture.creates.push({ tableName, data });

    const refusedFor = [
      data.subscriberEmail,
      data.subscriberWebhook,
      data.userId,
    ]
      .filter(Boolean)
      .map(idOf);

    if (
      refusedFor.some((value) => {
        return refused.includes(value);
      })
    ) {
      window.__fixture.refused.push(refusedFor[0]);
      throw new Error(CREATE_REFUSALS[tableName] || "Not allowed.");
    }

    const record = options.model;
    record._id = ObjectID.generate().toString();
    (RECORDS[tableName] || (RECORDS[tableName] = [])).push(record);

    return { data: record };
  });
};

// What the license server says of a license's use (its page's seat meter).
const ACTIVE_USAGE_ROUTE =
  /\/enterprise-license\/([0-9a-f-]{36})\/active-usage$/;

API.get = async (options) => {
  const route = String(options && options.url ? options.url.toString() : "");

  if (ACTIVE_USAGE_ROUTE.test(route)) {
    return {
      data: {
        currentUserCount: 184,
        activeInstanceIds: installations.map((record) => {
          return record.instanceId;
        }),
        masterAdminEmails: ["admin@acme.com"],
        calculatedAt: new Date().toISOString(),
        lastUsageReportedAt: "2026-12-11T06:00:00.000Z",
        nextInstanceStatusChangeAt: null,
      },
    };
  }

  return { data: { data: [], count: 0 } };
};

// A license page's customer access actions (#13779): what the server answers.
const CUSTOMER_ACCESS_ROUTE =
  /\/enterprise-license\/([0-9a-f-]{36})\/(send-license-email|revoke-page-links)$/;

const TWO_FACTOR_ROUTE =
  /\/user\/([0-9a-f-]{36})\/set-two-factor-auth-required$/;

API.post = async (options) => {
  const route = String(options.url ? options.url.toString() : "");
  const access = route.match(CUSTOMER_ACCESS_ROUTE);

  if (access) {
    window.__fixture.posts.push({
      licenseId: access[1].toLowerCase(),
      action: access[2],
      data: serialize(options.data),
    });

    return {
      data:
        access[2] === "send-license-email"
          ? {
              deliveryStatus: EnterpriseLicenseEmailDelivery.Sent,
              recipients: ["it-ops@acme.com", "procurement@acme.com"],
            }
          : { revokedCount: 2 },
    };
  }

  const match = route.match(TWO_FACTOR_ROUTE);

  if (!match) {
    return { data: { data: [], count: 0 } };
  }

  return await inFlight("posts", async () => {
    const userId = match[1].toLowerCase();
    window.__fixture.posts.push({ userId, data: serialize(options.data) });

    if (refused.includes(userId)) {
      window.__fixture.refused.push(userId);
      throw new Error(TWO_FACTOR_REFUSAL);
    }

    return { data: {} };
  });
};

/*
 * English, the fallback, is in the bundle; German, Japanese and Persian are
 * each a chunk of its own, loaded only by a page drawn in that language, as
 * the Dashboard loads a locale (src/Utils/I18nLocaleLoader.ts), and built as
 * the Dashboard ships them (server.js, SuiteHelpers/FixtureLocalesBuild.js).
 * Imported whole, they were parsed on every page load of every test (#8645).
 *
 * The Admin Dashboard's locales, under half a megabyte each, are still
 * imported whole for its pages.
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

/*
 * The Dashboard looks every string up by its English text, so the
 * separators i18next reads in a key (the "." and ":" of a sentence) are
 * turned off, as the Dashboard's own setup does. The Admin Dashboard reads
 * its own locale files, and its nested keys ("pages.enterpriseLicenses.title")
 * as nested; its shared components look English text up flat, per call.
 */
await i18next.use(initReactI18next).init(
  isAdmin
    ? {
        lng: language,
        fallbackLng: "en",
        resources: {
          en: { translation: ADMIN_EN },
          de: { translation: ADMIN_DE },
          ja: { translation: ADMIN_JA },
          fa: { translation: ADMIN_FA },
        },
        interpolation: { escapeValue: false },
      }
    : {
        lng: language,
        fallbackLng: "en",
        resources: await localeResources({
          language,
          english: EN,
          loaders: LOCALE_LOADERS,
        }),
        interpolation: { escapeValue: false },
        keySeparator: false,
        nsSeparator: false,
      },
);
// Dates in the reader's language ("vor 2 Stunden"), as Utils/i18n.ts sets them.
followLanguageForDates(i18next);
document.documentElement.lang = language;
// Persian reads right to left, as the Dashboard sets it for that language.
document.documentElement.dir = language === "fa" ? "rtl" : "ltr";

const PAGES = {
  workflows: { component: WorkflowsPage, trail: ["Workflows"] },
  workflow: {
    component: WorkflowPage,
    trail: ["Workflows", "Page the on-call team"],
  },
  monitors: { component: MonitorsPage, trail: ["Monitors"] },
  // The Subscribers page, on its first tab, Email (#9125).
  subscribers: {
    component: StatusPageSubscribersPage,
    trail: ["Status Pages", "Production Status Page", "Subscribers"],
  },
  licenses: {
    component: EnterpriseLicensesPage,
    trail: ["Admin Dashboard", "Settings", "Enterprise Licenses"],
  },
  license: {
    component: EnterpriseLicenseViewPage,
    trail: [
      "Admin Dashboard",
      "Settings",
      "Enterprise Licenses",
      "Acme Corporation",
    ],
  },
  users: {
    component: AdminUsersPage,
    trail: ["Admin Dashboard", "Users"],
  },
};

/*
 * The project the page is working in, for the pages that write in it (Add
 * in Bulk stamps every subscriber with it).
 */
const currentProject = new Project();
currentProject._id = PROJECT_ID;
currentProject.name = "Acme";

function Fixture() {
  Navigation.setNavigateHook(useNavigate());
  Navigation.setLocation(useLocation());
  Navigation.setParams(useParams());
  const { component: Page, trail } = PAGES[page] || PAGES.workflows;
  return (
    <main className="mx-auto max-w-[1500px] px-4 py-8 sm:px-8">
      <div className="mb-7 text-sm text-gray-500">
        {trail.map((title, index) => {
          return (
            <React.Fragment key={title}>
              {index > 0 ? <span className="mx-2">/</span> : null}
              {title}
            </React.Fragment>
          );
        })}
      </div>
      <Page
        pageRoute={Navigation.getCurrentRoute()}
        currentProject={page === "subscribers" ? currentProject : null}
        hasPaymentMethod={true}
      />
    </main>
  );
}

/*
 * Navigates as the Dashboard does (its src/Index.tsx): each navigation renders
 * at once, not in a React transition (Tests/Ops/E2EFixtureRouters).
 */
createRoot(document.getElementById("root")).render(
  <BrowserRouter useTransitions={false}>
    <Fixture />
  </BrowserRouter>,
);
