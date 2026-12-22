/*
 * Offline fixture for App Platforms, the product the apps on managed app and
 * container platforms moved to out of Cloud: the REAL App Platforms route
 * group (Routes/AppPlatformsRoutes - its layout, side menus, Overview, All
 * Environments, an environment's pages, its rules and Archived) and Cloud's
 * REAL resource view layout, under their real RouteMap patterns, as App.tsx
 * mounts them. Only the data boundary (ModelAPI, AnalyticsModelAPI, API,
 * Realtime) and the signed-in user are replaced. Every record is fabricated
 * for an "Acme Apps" workspace.
 *
 * Scenarios are picked with query parameters, parsed once at load:
 *
 *   ?state=   (default: six environments on four platforms, two of them
 *             quiet) | empty (no environment yet)
 *   ?lang=    de | fa (Persian, laid out right to left, as production does)
 *   ?theme=   dark adds html.dark (handled by server.js)
 *
 * Every read is recorded on window.__appPlatformsFixture: listRequests,
 * countRequests, itemRequests, apiRequests and unhandled - anything the
 * fixture does not model - and every monitor an app's Recommendations tab
 * makes, on creates. The spec asserts `unhandled` is empty.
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
import EN from "../../../App/FeatureSet/Dashboard/src/Locales/en.json";
import { localeResources } from "../../SuiteHelpers/FixtureLocales";
import { answerRecommendationCoverage } from "../../SuiteHelpers/RecommendationCoverageAnswers";
import { countByGroupOf } from "../../SuiteHelpers/CountByGroupAnswers";
import AppPlatformsRoutes from "../../../App/FeatureSet/Dashboard/src/Routes/AppPlatformsRoutes";
import CloudResourceViewLayout from "../../../App/FeatureSet/Dashboard/src/Pages/Cloud/View/Layout";
import RouteMap from "../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import PageMap from "../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import Project from "Common/Models/DatabaseModels/Project";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import EqualToOrNull from "Common/Types/BaseDatabase/EqualToOrNull";
import GreaterThan from "Common/Types/BaseDatabase/GreaterThan";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import Includes from "Common/Types/BaseDatabase/Includes";
import IncludesNone from "Common/Types/BaseDatabase/IncludesNone";
import IncludesNoneOrNull from "Common/Types/BaseDatabase/IncludesNoneOrNull";
import { Amber500, Indigo500 } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import IsNull from "Common/Types/BaseDatabase/IsNull";
import NotEqualOrNull from "Common/Types/BaseDatabase/NotEqualOrNull";
import NotNull from "Common/Types/BaseDatabase/NotNull";
import {
  APP_PLATFORMS_SUMMARY_ROUTE,
  appPlatformsSummaryToJSON,
  countAppPlatformsEnvironmentGroups,
  readAppPlatformsSummaryWindows,
  summarizeAppPlatformsEnvironments,
} from "Common/Types/Cloud/AppPlatformsSummary";
import {
  CloudEnvironmentStatus,
  buildCloudEnvironmentStatusQuery,
} from "Common/Types/Cloud/CloudEnvironmentStatus";
import { CloudProvider } from "Common/Types/Cloud/CloudPlatform";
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
import { setPageLanguage } from "Common/UI/Utils/PageLanguage";
import { followLanguageForDates } from "Common/UI/Utils/DateDisplayLanguage";

/*
 * ---------------------------------------------------------------------------
 * Scenario switches
 * ---------------------------------------------------------------------------
 */
const params = new URLSearchParams(window.location.search);
const EMPTY = params.get("state") === "empty";
// Every environment connected: the strip breaks them down by provider.
const ALL_CONNECTED = params.get("state") === "connected";
const LANGUAGE = ["de", "fa"].includes(params.get("lang"))
  ? params.get("lang")
  : "en";

/*
 * English, the fallback, is in the bundle; German and Persian are each a
 * chunk of its own, loaded only by a page drawn in that language, as the
 * Dashboard loads a locale (src/Utils/I18nLocaleLoader.ts), and built as the
 * Dashboard ships them (server.js, SuiteHelpers/FixtureLocalesBuild.js).
 * Imported whole, they were parsed on every page load of every test (#8366).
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
  lng: LANGUAGE,
  fallbackLng: "en",
  resources: await localeResources({
    language: LANGUAGE,
    english: EN,
    loaders: LOCALE_LOADERS,
  }),
  interpolation: { escapeValue: false },
  keySeparator: false,
  nsSeparator: false,
});
// Persian reads right to left, as production's followLanguageForPage sets it.
setPageLanguage(LANGUAGE);
// Dates in the reader's language ("vor 3 Stunden"), as Utils/i18n.ts sets them.
followLanguageForDates(i18next);

/*
 * ---------------------------------------------------------------------------
 * The workspace
 * ---------------------------------------------------------------------------
 */
const PROJECT_ID = "10000000-0000-4000-8000-000000000001";
const MINUTE = 60 * 1000;
const HOUR = 60 * MINUTE;
const LOADED_AT = Date.now();

function uuid(prefix, number) {
  return `${prefix}-0000-4000-8000-${String(number).padStart(12, "0")}`;
}

const project = Object.assign(new Project(), {
  _id: PROJECT_ID,
  name: "Acme Apps",
});

ProjectUtil.getCurrentProjectId = () => {
  return new ObjectID(PROJECT_ID);
};
ProjectUtil.getCurrentProject = () => {
  return project;
};
UserUtil.getUserId = () => {
  return new ObjectID("10000000-0000-4000-8000-000000000002");
};
UserUtil.isMasterAdmin = () => {
  return false;
};
UserUtil.isLoggedIn = () => {
  return true;
};

const GRANTED = [Permission.ProjectOwner];

PermissionUtil.getAllPermissions = () => {
  return GRANTED;
};
PermissionUtil.getProjectPermissions = () => {
  return {
    _type: "UserTenantAccessPermission",
    projectId: new ObjectID(PROJECT_ID),
    permissions: GRANTED.map((permission) => {
      return {
        _type: "UserPermission",
        permission: permission,
        labelIds: [],
        isBlockPermission: false,
      };
    }),
  };
};
PermissionUtil.getGlobalPermissions = () => {
  return null;
};

/*
 * Six environments on four platforms - two of them quiet, the oldest
 * first on its platform's card - and one resource of a cloud account, which
 * is Cloud's and never listed here.
 */
function environment(number, fields) {
  return {
    _id: uuid("71000000", number),
    projectId: PROJECT_ID,
    cloudResourceKind: "environment",
    isArchived: false,
    createdAt: new Date(LOADED_AT - 30 * 24 * HOUR),
    ...fields,
  };
}

const ENVIRONMENTS = EMPTY
  ? []
  : [
      environment(1, {
        name: "checkout · us-east-1 · 4109-2277-8841",
        cloudPlatform: "aws_ecs",
        cloudProvider: "aws",
        cloudAccountId: "4109-2277-8841",
        cloudRegion: "us-east-1",
        resourceIdentifier: "aws_ecs|4109-2277-8841|us-east-1",
        otelCollectorStatus: "connected",
        lastSeenAt: new Date(LOADED_AT - MINUTE),
      }),
      environment(2, {
        name: "billing · eu-west-1 · 4109-2277-8841",
        cloudPlatform: "aws_ecs",
        cloudProvider: "aws",
        cloudAccountId: "4109-2277-8841",
        cloudRegion: "eu-west-1",
        resourceIdentifier: "aws_ecs|4109-2277-8841|eu-west-1",
        otelCollectorStatus: "disconnected",
        lastSeenAt: new Date(LOADED_AT - 3 * HOUR),
      }),
      environment(3, {
        name: "api · europe-west1 · acme-prod",
        cloudPlatform: "gcp_cloud_run",
        cloudProvider: "gcp",
        cloudAccountId: "acme-prod",
        cloudRegion: "europe-west1",
        resourceIdentifier: "gcp_cloud_run|acme-prod|europe-west1",
        otelCollectorStatus: "connected",
        lastSeenAt: new Date(LOADED_AT - MINUTE),
      }),
      environment(4, {
        name: "worker · us-central1 · acme-prod",
        cloudPlatform: "gcp_cloud_run",
        cloudProvider: "gcp",
        cloudAccountId: "acme-prod",
        cloudRegion: "us-central1",
        resourceIdentifier: "gcp_cloud_run|acme-prod|us-central1",
        otelCollectorStatus: "connected",
        lastSeenAt: new Date(LOADED_AT - 2 * MINUTE),
      }),
      environment(5, {
        name: "reports · westeurope · core-prod-sub",
        cloudPlatform: "azure_container_apps",
        cloudProvider: "azure",
        cloudAccountId: "core-prod-sub",
        cloudRegion: "westeurope",
        resourceIdentifier: "azure_container_apps|core-prod-sub|westeurope",
        otelCollectorStatus: "connected",
        lastSeenAt: new Date(LOADED_AT - MINUTE),
      }),
      environment(6, {
        name: "web · eastus · core-prod-sub",
        cloudPlatform: "azure_app_service",
        cloudProvider: "azure",
        cloudAccountId: "core-prod-sub",
        cloudRegion: "eastus",
        resourceIdentifier: "azure_app_service|core-prod-sub|eastus",
        otelCollectorStatus: "disconnected",
        lastSeenAt: null,
      }),
    ];

if (ALL_CONNECTED) {
  for (const row of ENVIRONMENTS) {
    row.otelCollectorStatus = "connected";
    row.lastSeenAt = new Date(LOADED_AT - MINUTE);
  }
}

const RESOURCE = {
  _id: uuid("72000000", 1),
  projectId: PROJECT_ID,
  name: "vm-prod-01",
  cloudResourceKind: "resource",
  cloudProvider: "azure",
  cloudResourceType: "Microsoft.Compute/virtualMachines",
  isArchived: false,
};

/*
 * The apps the environments run, as ingest names them: in checkout (ECS),
 * checkout-api deployed 25 minutes ago - revision 43 replaced 42, one task
 * still draining on 42 - and inventory, quiet for two hours; billing's one
 * app quiet with its environment; on Cloud Run, api (deployed an hour ago,
 * erroring at 6.2%) and worker; reports on Container Apps, rolled back 40
 * minutes ago from v12abc (deployed two days ago) to v11def. The App Service
 * environment that never reported has none.
 */
const ECS_CLUSTER = "arn:aws:ecs:us-east-1:4109-2277-8841:cluster/production";

function app(number, environmentNumber, fields) {
  return {
    _id: uuid("75000000", number),
    projectId: PROJECT_ID,
    cloudResourceId: uuid("71000000", environmentNumber),
    createdAt: new Date(LOADED_AT - 10 * 24 * HOUR),
    ...fields,
  };
}

const APPS = EMPTY
  ? []
  : [
      app(1, 1, {
        name: "checkout-api",
        appKey: "checkout-api-production",
        groupName: "production",
        cloudPlatform: "aws_ecs",
        telemetryAttributes: {
          "aws.ecs.task.family": "checkout-api",
          "aws.ecs.cluster.arn": ECS_CLUSTER,
        },
        serviceName: "checkout-api",
        image:
          "4109-2277-8841.dkr.ecr.us-east-1.amazonaws.com/checkout-api:2.4.1",
        revisionAttribute: "aws.ecs.task.revision",
        currentRevision: "43",
        currentRevisionSince: new Date(LOADED_AT - 25 * MINUTE),
        previousRevision: "42",
        lastSeenAt: new Date(LOADED_AT - MINUTE),
      }),
      app(2, 1, {
        name: "inventory",
        appKey: "inventory-production",
        groupName: "production",
        cloudPlatform: "aws_ecs",
        telemetryAttributes: {
          "aws.ecs.task.family": "inventory",
          "aws.ecs.cluster.arn": ECS_CLUSTER,
        },
        serviceName: "inventory",
        revisionAttribute: "aws.ecs.task.revision",
        currentRevision: "8",
        currentRevisionSince: new Date(LOADED_AT - 6 * 24 * HOUR),
        lastSeenAt: new Date(LOADED_AT - 2 * HOUR),
      }),
      app(3, 2, {
        name: "billing-api",
        appKey: "billing-api",
        cloudPlatform: "aws_ecs",
        telemetryAttributes: { "aws.ecs.task.family": "billing-api" },
        revisionAttribute: "aws.ecs.task.revision",
        currentRevision: "12",
        currentRevisionSince: new Date(LOADED_AT - 9 * 24 * HOUR),
        lastSeenAt: new Date(LOADED_AT - 3 * HOUR),
      }),
      app(4, 3, {
        name: "api",
        appKey: "api",
        cloudPlatform: "gcp_cloud_run",
        telemetryAttributes: { "faas.name": "api" },
        serviceName: "api",
        revisionAttribute: "faas.version",
        currentRevision: "api-00042-xyz",
        currentRevisionSince: new Date(LOADED_AT - HOUR),
        previousRevision: "api-00041-abc",
        lastSeenAt: new Date(LOADED_AT - MINUTE),
      }),
      app(5, 4, {
        name: "worker",
        appKey: "worker",
        cloudPlatform: "gcp_cloud_run",
        telemetryAttributes: { "faas.name": "worker" },
        revisionAttribute: "faas.version",
        currentRevision: "worker-00007-k2j",
        currentRevisionSince: new Date(LOADED_AT - 4 * 24 * HOUR),
        lastSeenAt: new Date(LOADED_AT - 2 * MINUTE),
      }),
      app(6, 5, {
        name: "reports",
        appKey: "reports",
        cloudPlatform: "azure_container_apps",
        telemetryAttributes: { "service.name": "reports" },
        serviceName: "reports",
        revisionAttribute: "service.version",
        currentRevision: "reports--v11def",
        currentRevisionSince: new Date(LOADED_AT - 40 * MINUTE),
        previousRevision: "reports--v12abc",
        lastSeenAt: new Date(LOADED_AT - MINUTE),
      }),
    ];

// Their revisions: each app's first is its baseline, the rest are deploys.
function revision(number, appNumber, environmentNumber, fields) {
  return {
    _id: uuid("76000000", number),
    projectId: PROJECT_ID,
    cloudAppId: uuid("75000000", appNumber),
    cloudResourceId: uuid("71000000", environmentNumber),
    cloudApp: Object.assign(
      {},
      APPS.find((row) => {
        return row._id === uuid("75000000", appNumber);
      }) || {},
    ),
    ...fields,
  };
}

const REVISIONS = EMPTY
  ? []
  : [
      revision(1, 1, 1, {
        revision: "41",
        firstSeenAt: new Date(LOADED_AT - 10 * 24 * HOUR),
        lastSeenAt: new Date(LOADED_AT - 3 * 24 * HOUR),
      }),
      revision(2, 1, 1, {
        revision: "42",
        previousRevision: "41",
        firstSeenAt: new Date(LOADED_AT - 3 * 24 * HOUR),
        lastSeenAt: new Date(LOADED_AT - 2 * MINUTE),
      }),
      revision(3, 1, 1, {
        revision: "43",
        previousRevision: "42",
        firstSeenAt: new Date(LOADED_AT - 25 * MINUTE),
        lastSeenAt: new Date(LOADED_AT - MINUTE),
      }),
      revision(4, 2, 1, {
        revision: "8",
        firstSeenAt: new Date(LOADED_AT - 6 * 24 * HOUR),
        lastSeenAt: new Date(LOADED_AT - 2 * HOUR),
      }),
      revision(5, 3, 2, {
        revision: "12",
        firstSeenAt: new Date(LOADED_AT - 9 * 24 * HOUR),
        lastSeenAt: new Date(LOADED_AT - 3 * HOUR),
      }),
      revision(6, 4, 3, {
        revision: "api-00041-abc",
        firstSeenAt: new Date(LOADED_AT - 5 * 24 * HOUR),
        lastSeenAt: new Date(LOADED_AT - 50 * MINUTE),
      }),
      revision(7, 4, 3, {
        revision: "api-00042-xyz",
        previousRevision: "api-00041-abc",
        firstSeenAt: new Date(LOADED_AT - HOUR),
        lastSeenAt: new Date(LOADED_AT - MINUTE),
      }),
      revision(8, 5, 4, {
        revision: "worker-00007-k2j",
        firstSeenAt: new Date(LOADED_AT - 4 * 24 * HOUR),
        lastSeenAt: new Date(LOADED_AT - 2 * MINUTE),
      }),
      // reports went back to v11def when v12abc stopped, 40 minutes ago.
      revision(9, 6, 5, {
        revision: "reports--v11def",
        firstSeenAt: new Date(LOADED_AT - 5 * 24 * HOUR),
        lastSeenAt: new Date(LOADED_AT - MINUTE),
      }),
      revision(10, 6, 5, {
        revision: "reports--v12abc",
        previousRevision: "reports--v11def",
        firstSeenAt: new Date(LOADED_AT - 2 * 24 * HOUR),
        lastSeenAt: new Date(LOADED_AT - 40 * MINUTE),
      }),
    ];

/*
 * The checkout environment's running tasks: CPU 30%, 36% and 42%, 1.5 GiB in
 * all - checkout-api's, two on revision 43 and one still on 42.
 */
const INSTANCES = EMPTY
  ? []
  : [1, 2, 3].map((number) => {
      return {
        _id: uuid("73000000", number),
        projectId: PROJECT_ID,
        cloudResourceId: uuid("71000000", 1),
        cloudAppId: uuid("75000000", 1),
        cloudApp: { _id: uuid("75000000", 1), name: "checkout-api" },
        revision: number === 3 ? "42" : "43",
        instanceName: `checkout/${number}a2b3c4d5e6f7`,
        lastSeenAt: new Date(LOADED_AT - number * MINUTE),
        latestCpuPercent: 24 + number * 6,
        latestMemoryBytes: 256 * 1024 * 1024 * number,
      };
    });

/*
 * The other running apps' instances: api's two on Cloud Run, worker's one,
 * reports' one replica. Counted on their apps, not on checkout.
 */
function instance(number, appNumber, environmentNumber, fields) {
  return {
    _id: uuid("73000000", number),
    projectId: PROJECT_ID,
    cloudResourceId: uuid("71000000", environmentNumber),
    cloudAppId: uuid("75000000", appNumber),
    lastSeenAt: new Date(LOADED_AT - MINUTE),
    ...fields,
  };
}

const OTHER_INSTANCES = EMPTY
  ? []
  : [
      instance(11, 4, 3, {
        instanceName: "00f1a2b3c4d5e6f7",
        revision: "api-00042-xyz",
      }),
      instance(12, 4, 3, {
        instanceName: "00f1a2b3c4d5e6f8",
        revision: "api-00042-xyz",
      }),
      instance(13, 5, 4, {
        instanceName: "00a9b8c7d6e5f4a3",
        revision: "worker-00007-k2j",
      }),
      instance(14, 6, 5, {
        instanceName: "reports--v11def-6d9f8-xk2lp",
        revision: "reports--v11def",
      }),
    ];

/*
 * Each app's requests, errors and p95 in the last hour, as the grouped trace
 * read answers them, and each of checkout-api's revisions'.
 */
const APP_SIGNALS = {
  [uuid("75000000", 1)]: { count: 1284, errorCount: 19, p95DurationMs: 122 },
  [uuid("75000000", 4)]: { count: 412, errorCount: 26, p95DurationMs: 340 },
  [uuid("75000000", 5)]: { count: 98, errorCount: 0, p95DurationMs: 45 },
  [uuid("75000000", 6)]: { count: 230, errorCount: 3, p95DurationMs: 88 },
};

const REVISION_SIGNALS = {
  43: { count: 820, errorCount: 18, p95DurationMs: 131 },
  42: { count: 464, errorCount: 1, p95DurationMs: 104 },
};

// One rule of each kind: App Platforms', Cloud's, and one for both.
function rule(number, fields) {
  return {
    _id: uuid("74000000", number),
    projectId: PROJECT_ID,
    isEnabled: true,
    createdAt: new Date(LOADED_AT - number * 24 * HOUR),
    ...fields,
  };
}

const OWNER_RULES = [
  rule(1, {
    name: "Payments team owns checkout",
    description: "Every checkout environment, wherever it runs.",
    cloudResourceKind: "environment",
    nameRegexPattern: "^checkout",
  }),
  rule(2, {
    name: "Platform team owns VMs",
    description: "Cloud's own: the virtual machines in our accounts.",
    cloudResourceKind: "resource",
  }),
  rule(3, {
    name: "Production owners",
    description: "Made before Cloud and App Platforms were split.",
    nameRegexPattern: "prod",
  }),
];

const LABEL_RULES = [
  rule(11, {
    name: "Label EU environments",
    description: "Environments in Europe get the region:eu label.",
    cloudResourceKind: "environment",
    nameRegexPattern: "europe|west",
  }),
  rule(12, {
    name: "Label every production row",
    description: "Made before Cloud and App Platforms were split.",
    nameRegexPattern: "prod",
  }),
];

/*
 * The lines the environments' feeds hold for their apps' changes, as
 * CloudAppChangeRecorder writes them (buildCloudAppChangeFeedMarkdown):
 * checkout-api's deploy of 43 in checkout's feed, and reports' rollback in
 * its environment's.
 */
function appLink(environmentNumber, appNumber) {
  return `/dashboard/${PROJECT_ID}/app-platforms/${uuid("71000000", environmentNumber)}/apps/${uuid("75000000", appNumber)}`;
}

const FEED = EMPTY
  ? []
  : [
      {
        _id: uuid("78000000", 1),
        projectId: PROJECT_ID,
        cloudResourceId: uuid("71000000", 1),
        cloudResourceFeedEventType: "AppDeployed",
        displayColor: Indigo500,
        feedInfoInMarkdown: `🚀 Deployed [production/checkout-api](${appLink(1, 1)}): revision **43** replaced **42**.`,
        postedAt: new Date(LOADED_AT - 25 * MINUTE),
        createdAt: new Date(LOADED_AT - 25 * MINUTE),
      },
      {
        _id: uuid("78000000", 2),
        projectId: PROJECT_ID,
        cloudResourceId: uuid("71000000", 5),
        cloudResourceFeedEventType: "AppRolledBack",
        displayColor: Amber500,
        feedInfoInMarkdown: `↩️ Rolled back [reports](${appLink(5, 6)}) to revision **v11def**: revision **v12abc** stopped reporting.`,
        postedAt: new Date(LOADED_AT - 40 * MINUTE),
        createdAt: new Date(LOADED_AT - 40 * MINUTE),
      },
    ];

// The service checkout-api's telemetry is under, in Services.
const SERVICES = EMPTY
  ? []
  : [{ _id: uuid("77000000", 1), projectId: PROJECT_ID, name: "checkout-api" }];

/*
 * What an app's recommended monitors are made with: the project's monitor
 * statuses and severities. No monitor exists yet; the ones the
 * Recommendations tab makes are kept, as the server keeps them.
 */
const MONITOR_STATUSES = [
  {
    _id: uuid("79100000", 1),
    name: "Operational",
    isOperationalState: true,
    isOfflineState: false,
    priority: 1,
    color: new Color("#10b981"),
    isArchived: false,
  },
  {
    _id: uuid("79100000", 2),
    name: "Offline",
    isOperationalState: false,
    isOfflineState: true,
    priority: 2,
    color: new Color("#ef4444"),
    isArchived: false,
  },
];

const INCIDENT_SEVERITIES = [
  {
    _id: uuid("79200000", 1),
    name: "Critical",
    order: 1,
    color: new Color("#dc2626"),
    isArchived: false,
  },
  {
    _id: uuid("79200000", 2),
    name: "Minor",
    order: 2,
    color: new Color("#f59e0b"),
    isArchived: false,
  },
];

const ALERT_SEVERITIES = [
  {
    _id: uuid("79300000", 1),
    name: "High",
    order: 1,
    color: new Color("#dc2626"),
    isArchived: false,
  },
];

const MONITORS = [];

const TABLES = {
  CloudResource: [...ENVIRONMENTS, RESOURCE],
  Service: SERVICES,
  CloudResourceInstance: [...INSTANCES, ...OTHER_INSTANCES],
  CloudApp: APPS,
  CloudAppRevision: REVISIONS,
  CloudResourceOwnerRule: OWNER_RULES,
  CloudResourceLabelRule: LABEL_RULES,
  CloudResourceFeed: FEED,
  // An app's Recommendations tab: what it reads, and the monitors it makes.
  Monitor: MONITORS,
  MonitorStatus: MONITOR_STATUSES,
  IncidentSeverity: INCIDENT_SEVERITIES,
  AlertSeverity: ALERT_SEVERITIES,
  RecommendationDismissal: [],
  OnCallDutyPolicy: [],
};

/*
 * ---------------------------------------------------------------------------
 * The data boundary
 * ---------------------------------------------------------------------------
 */
const fixture = {
  listRequests: [],
  countRequests: [],
  itemRequests: [],
  aggregateRequests: [],
  apiRequests: [],
  analyticsRequests: [],
  creates: [],
  unhandled: [],
};
window.__appPlatformsFixture = fixture;

function tableName(modelType) {
  return new modelType().tableName || "";
}

// A query, as it reads in the spec: Includes and EqualToOrNull by their values.
function serialize(query) {
  const plain = {};
  for (const [field, value] of Object.entries(query || {})) {
    if (value instanceof EqualToOrNull) {
      plain[field] = { equalToOrNull: String(value.value) };
    } else if (value instanceof Includes) {
      plain[field] = { includes: value.values.map(String) };
    } else if (value instanceof IncludesNone) {
      plain[field] = { includesNone: value.values.map(String) };
    } else if (value instanceof IncludesNoneOrNull) {
      plain[field] = { includesNoneOrNull: value.values.map(String) };
    } else if (isRelationQuery(field, value)) {
      plain[field] = serialize(value);
    } else if (value && typeof value === "object" && value._type) {
      plain[field] = { [value._type]: String(value.value ?? "") };
    } else if (value instanceof ObjectID) {
      plain[field] = value.toString();
    } else {
      plain[field] = value;
    }
  }
  return plain;
}

function idsOf(value) {
  if (Array.isArray(value)) {
    return value.map((entry) => {
      return String(entry && entry._id ? entry._id : entry);
    });
  }
  return value === undefined || value === null ? [] : [String(value)];
}

/*
 * The relations the pages read through, as the database joins them: the
 * environment an app or a deploy runs in, by the id the row holds. All Apps
 * asks for its apps through it, and reads each row's platform, account and
 * Region on it (#12685); Recent deploys asks for its deploys through it
 * (#12437).
 */
const RELATIONS = {
  cloudResource: { table: "CloudResource", idField: "cloudResourceId" },
};

// A filter on a relation's own columns: a plain object, not an operator.
function isRelationQuery(field, wanted) {
  return (
    Boolean(RELATIONS[field]) &&
    wanted !== null &&
    typeof wanted === "object" &&
    Object.getPrototypeOf(wanted) === Object.prototype
  );
}

// The row a relation of `row` points at, or null where it points at none.
function relatedRowOf(row, relation) {
  const { table, idField } = RELATIONS[relation];
  if (row[idField] === undefined || row[idField] === null) {
    return null;
  }
  return (
    (TABLES[table] || []).find((related) => {
      return related._id === String(row[idField]);
    }) || null
  );
}

/*
 * A row as a read that selects relations gets it: each relation it selects
 * joined, with the columns asked for - and nothing where it points at none.
 */
function withSelectedRelations(row, select) {
  const joined = { ...row };
  for (const [field, wanted] of Object.entries(select || {})) {
    if (!isRelationQuery(field, wanted)) {
      continue;
    }
    const related = relatedRowOf(row, field);
    if (!related) {
      delete joined[field];
      continue;
    }
    const picked = { _id: related._id };
    for (const [column, isSelected] of Object.entries(wanted)) {
      if (isSelected === true && related[column] !== undefined) {
        picked[column] = related[column];
      }
    }
    joined[field] = picked;
  }
  return joined;
}

// A query, matched as the server would, for the columns these pages read.
function rowMatches(row, query) {
  for (const [field, wanted] of Object.entries(query || {})) {
    if (field === "projectId") {
      continue;
    }
    /*
     * A filter through a relation - `cloudResource: { isArchived: false,
     * ... }` - holds of the row it points at, as the database joins them; a
     * row that points at none is not kept.
     */
    if (isRelationQuery(field, wanted)) {
      const related = relatedRowOf(row, field);
      if (!related || !rowMatches(related, wanted)) {
        return false;
      }
      continue;
    }
    if (wanted instanceof EqualToOrNull) {
      if (
        row[field] !== undefined &&
        row[field] !== null &&
        String(row[field]) !== String(wanted.value)
      ) {
        return false;
      }
      continue;
    }
    if (wanted instanceof Includes) {
      const allowed = wanted.values.map(String);
      if (
        !idsOf(row[field]).some((entry) => {
          return allowed.includes(entry);
        })
      ) {
        return false;
      }
      continue;
    }
    /*
     * None of those values - and, as the server's NOT IN reads it, never a
     * column that holds nothing.
     */
    if (wanted instanceof IncludesNone) {
      const refused = wanted.values.map(String);
      const held = idsOf(row[field]);
      if (
        held.length === 0 ||
        held.some((entry) => {
          return refused.includes(entry);
        })
      ) {
        return false;
      }
      continue;
    }
    /*
     * A chip set to "is not" (Cloud Account): none of those values, a
     * column that holds nothing included - the server's (NOT IN ... OR IS
     * NULL), as every list's "is not" reads since #10581.
     */
    if (wanted instanceof IncludesNoneOrNull) {
      const refused = wanted.values.map(String);
      if (
        idsOf(row[field]).some((entry) => {
          return refused.includes(entry);
        })
      ) {
        return false;
      }
      continue;
    }
    if (wanted instanceof ObjectID) {
      if (String(row[field]) !== wanted.toString()) {
        return false;
      }
      continue;
    }
    // The revisions' and the strip's reads: set, in a window, after a time.
    if (wanted instanceof NotNull) {
      if (row[field] === undefined || row[field] === null) {
        return false;
      }
      continue;
    }
    // The strip's environments that never reported: not set.
    if (wanted instanceof IsNull) {
      if (row[field] !== undefined && row[field] !== null) {
        return false;
      }
      continue;
    }
    /*
     * ...and not connected: anything but the value, a column that holds
     * nothing included - the server's (<> value OR IS NULL).
     */
    if (wanted instanceof NotEqualOrNull) {
      if (
        row[field] !== undefined &&
        row[field] !== null &&
        String(row[field]) === String(wanted.value)
      ) {
        return false;
      }
      continue;
    }
    if (wanted instanceof InBetween) {
      const time = new Date(row[field] || 0).getTime();
      if (
        time < new Date(wanted.startValue).getTime() ||
        time > new Date(wanted.endValue).getTime()
      ) {
        return false;
      }
      continue;
    }
    if (wanted instanceof GreaterThan) {
      if (
        new Date(row[field] || 0).getTime() <= new Date(wanted.value).getTime()
      ) {
        return false;
      }
      continue;
    }
    if (
      typeof wanted === "string" ||
      typeof wanted === "number" ||
      typeof wanted === "boolean"
    ) {
      if (String(row[field] ?? "") !== String(wanted)) {
        return false;
      }
    }
  }
  return true;
}

function rowsOf(modelType, query) {
  return rowsNamed(tableName(modelType), query);
}

// A table's rows the query keeps, the table by its name.
function rowsNamed(name, query) {
  return (TABLES[name] || []).filter((row) => {
    return rowMatches(row, query);
  });
}

// The tables the pages read that the fixture keeps empty, as a new project's are.
const EMPTY_TABLES = [
  "Label",
  "IncidentState",
  "AlertState",
  "Incident",
  "Alert",
  "Team",
  "User",
  "CloudResourceOwnerUser",
  "CloudResourceOwnerTeam",
  "TelemetryIngestionKey",
  "ProjectUser",
  // The telemetry explorers' pickers and saved views, and the metric catalog.
  "Host",
  "DockerHost",
  "PodmanHost",
  "KubernetesCluster",
  "LogSavedView",
  "MetricType",
  // A cloud resource's side menu counts the maintenance that holds it.
  "ScheduledMaintenance",
  "ScheduledMaintenanceState",
  // The Incidents and Alerts tabs' create forms.
  "IncidentCustomField",
  "IncidentNoteTemplate",
  "AlertCustomField",
  "AlertNoteTemplate",
  /*
   * The environments report through the collector, and no cloud account is
   * connected: an app off App Service that no Cloud Resource is found for
   * counts its cloud's connections to say which Setup check row it is.
   */
  "CloudConnection",
];

function isModelled(modelType) {
  const name = tableName(modelType);
  return Boolean(TABLES[name]) || EMPTY_TABLES.includes(name);
}

ModelAPI.getList = async (options) => {
  const name = tableName(options.modelType);
  fixture.listRequests.push({
    modelName: name,
    query: serialize(options.query),
  });

  if (!isModelled(options.modelType)) {
    fixture.unhandled.push({ kind: "list", modelName: name });
  }

  let rows = rowsOf(options.modelType, options.query);

  const sort = options.sort || {};
  const [sortField] = Object.keys(sort);
  if (sortField) {
    const direction = String(sort[sortField]).toLowerCase().startsWith("desc")
      ? -1
      : 1;
    rows = [...rows].sort((a, b) => {
      const left = a[sortField];
      const right = b[sortField];
      // Times by time and numbers by number, as the server sorts them.
      if (left instanceof Date || right instanceof Date) {
        return (
          ((left ? new Date(left).getTime() : 0) -
            (right ? new Date(right).getTime() : 0)) *
          direction
        );
      }
      if (typeof left === "number" && typeof right === "number") {
        return (left - right) * direction;
      }
      return String(left ?? "").localeCompare(String(right ?? "")) * direction;
    });
  }

  const skip = options.skip || 0;
  const limit = options.limit || rows.length;

  return {
    data: rows.slice(skip, skip + limit).map((row) => {
      return Object.assign(
        new options.modelType(),
        withSelectedRelations(row, options.select),
      );
    }),
    count: rows.length,
    skip: skip,
    limit: limit,
  };
};

ModelAPI.count = async (options) => {
  const name = tableName(options.modelType);
  fixture.countRequests.push({
    modelName: name,
    query: serialize(options.query),
  });

  if (!isModelled(options.modelType)) {
    fixture.unhandled.push({ kind: "count", modelName: name });
  }

  return rowsOf(options.modelType, options.query).length;
};

/*
 * A grouped count (count-by-group, #12436): the Cloud Account chips of All
 * Environments and All Apps offer the accounts of the environments, by
 * cloud and account, from one (#12685) - the rows the query keeps,
 * grouped and counted, the largest first, as the server answers.
 */
ModelAPI.countByGroup = async (options) => {
  const name = tableName(options.modelType);
  fixture.countRequests.push({
    modelName: name,
    query: serialize(options.query),
    groupBy: [...(options.groupBy || [])],
  });

  if (!isModelled(options.modelType)) {
    fixture.unhandled.push({ kind: "countByGroup", modelName: name });
  }

  return countByGroupOf({
    records: rowsOf(options.modelType, options.query),
    groupBy: options.groupBy,
  });
};

ModelAPI.getItem = async (options) => {
  const name = tableName(options.modelType);
  fixture.itemRequests.push({
    modelName: name,
    id: options.id.toString(),
    select: Object.keys(options.select || {}).sort(),
  });

  if (!isModelled(options.modelType)) {
    fixture.unhandled.push({ kind: "item", modelName: name });
    return null;
  }

  const found = (TABLES[name] || []).find((row) => {
    return row._id === options.id.toString();
  });

  return found ? Object.assign(new options.modelType(), found) : null;
};

/*
 * A monitor an app's Recommendations tab makes: kept, so what covers a
 * recommendation is read back as the server answers it, and recorded with
 * what it reads by - its span or metric filter - and what it is linked to.
 */
async function createModel(options) {
  const name = tableName(options.modelType);
  const model = options.model;
  const step =
    model.monitorSteps?.data?.monitorStepsInstanceArray?.[0]?.data || {};
  const scope =
    step.traceMonitor?.attributes ||
    step.metricMonitor?.metricViewConfig?.queryConfigs?.[0]?.metricQueryData
      ?.filterData?.attributes ||
    null;

  fixture.creates.push({
    modelName: name,
    name: model.name,
    monitorType: model.monitorType,
    scope: scope ? { ...scope } : null,
    metricName:
      step.metricMonitor?.metricViewConfig?.queryConfigs?.[0]?.metricQueryData
        ?.filterData?.metricName || null,
    spanStatuses: step.traceMonitor?.spanStatuses || null,
    serviceIds: (step.traceMonitor?.telemetryServiceIds || []).map(String),
    cloudResourceIds: (model.cloudResources || []).map((item) => {
      return String(item.id || item._id);
    }),
  });

  if (name !== "Monitor") {
    fixture.unhandled.push({ kind: "create", modelName: name });
    return new HTTPResponse(200, {}, {});
  }

  const created = {
    _id: uuid("79000000", MONITORS.length + 1),
    projectId: PROJECT_ID,
    name: model.name,
    monitorType: model.monitorType,
    monitorSteps: model.monitorSteps,
  };
  MONITORS.push(created);
  return new HTTPResponse(200, created, {});
}

ModelAPI.create = createModel;
ModelAPI.createOrUpdate = createModel;

/*
 * Telemetry: an environment's spans and metrics, as aggregates - a smooth
 * series over the last half hour, scaled to what each one counts: requests,
 * the few that errored, a p95 in nanoseconds, a metric's own value.
 */
function seriesOf(base, swing) {
  const data = [];
  for (let step = 30; step >= 0; step--) {
    data.push({
      timestamp: new Date(LOADED_AT - step * MINUTE).toISOString(),
      value: base + swing * Math.sin(step / 4),
    });
  }
  return data;
}

AnalyticsModelAPI.aggregate = async (options) => {
  const name = tableName(options.modelType);
  const aggregateBy = options.aggregateBy || {};
  const query = aggregateBy.query || {};
  fixture.aggregateRequests.push({
    modelName: name,
    aggregationType: aggregateBy.aggregationType || null,
  });

  // The analytics tables are named by version (SpanItemV3, MetricItemV3).
  if (name.startsWith("Span")) {
    if (
      String(aggregateBy.aggregationType || "")
        .toLowerCase()
        .includes("95")
    ) {
      // 120 ms, in nanoseconds.
      return { data: seriesOf(120e6, 20e6) };
    }
    if (query.statusCode !== undefined) {
      return { data: seriesOf(0.6, 0.4) };
    }
    return { data: seriesOf(42, 8) };
  }

  // A metric: CPU as a fraction, memory in bytes.
  return {
    data: String(query.name || "").includes("memory")
      ? seriesOf(512 * 1024 * 1024, 64 * 1024 * 1024)
      : seriesOf(0.38, 0.06),
  };
};

AnalyticsModelAPI.getList = async (options) => {
  fixture.listRequests.push({
    modelName: tableName(options.modelType),
    query: {},
  });
  return { data: [], count: 0, skip: 0, limit: options.limit || 10 };
};

AnalyticsModelAPI.count = async () => {
  return 0;
};

function ok(data) {
  return new HTTPResponse(200, data, {});
}

// A grouped value as the text the column holds, or null for none.
function textOf(value) {
  return value === null || value === undefined ? null : String(value);
}

/*
 * App Platforms at a glance, as the server counts it for the Overview's
 * strip (AppPlatformsSummaryReader, #12437): the environments by cloud and
 * by whether they report, in one grouped count, and those never heard
 * from; the instances heard from in the live window; the environments'
 * apps, those heard from in the live window, and their deploys in the
 * deploys' window - an app and a deploy through the environment it runs
 * in, archived ones left out.
 */
function appPlatformsSummaryOf(windows) {
  const now = Date.now();
  const liveSince = new Date(now - windows.liveWindowMinutes * MINUTE);
  const deploysSince = new Date(now - windows.deploysWindowHours * HOUR);
  const environments = {
    isArchived: false,
    cloudResourceKind: "environment",
  };

  const counted = countAppPlatformsEnvironmentGroups({
    groups: countByGroupOf({
      records: rowsNamed("CloudResource", environments),
      groupBy: ["cloudProvider", "otelCollectorStatus"],
    }).groups.map((group) => {
      return {
        cloudProvider: textOf(group.values["cloudProvider"]),
        otelCollectorStatus: textOf(group.values["otelCollectorStatus"]),
        count: group.count,
      };
    }),
    providers: Object.values(CloudProvider),
  });
  const waiting = rowsNamed("CloudResource", {
    ...environments,
    ...buildCloudEnvironmentStatusQuery(CloudEnvironmentStatus.Waiting),
  }).length;
  const apps = rowsNamed("CloudApp", { cloudResource: environments }).length;
  const runningApps = rowsNamed("CloudApp", {
    cloudResource: environments,
    lastSeenAt: new GreaterThan(liveSince),
  }).length;

  return {
    liveWindowMinutes: windows.liveWindowMinutes,
    deploysWindowHours: windows.deploysWindowHours,
    ...summarizeAppPlatformsEnvironments({
      total: counted.total,
      connected: counted.connected,
      waiting,
      byProvider: counted.byProvider,
    }),
    liveInstances: rowsNamed("CloudResourceInstance", {
      lastSeenAt: new GreaterThan(liveSince),
    }).length,
    apps,
    runningApps: Math.min(apps, runningApps),
    // A deploy names the revision it replaced; an app's first does not.
    deploys: rowsNamed("CloudAppRevision", {
      cloudResource: environments,
      firstSeenAt: new GreaterThan(deploysSince),
      previousRevision: new NotNull(),
    }).length,
  };
}

async function handleApi(method, options) {
  const url = new URL(options.url.toString(), window.location.origin);
  fixture.apiRequests.push({ method, url: url.pathname });

  /*
   * The Overview's strip, in one request (#12437): its numbers in the
   * windows it names, and a window the server refuses refused the same way.
   */
  if (
    method === "POST" &&
    url.pathname.endsWith(`/cloud-resource${APP_PLATFORMS_SUMMARY_ROUTE}`)
  ) {
    let windows;
    try {
      windows = readAppPlatformsSummaryWindows(options.data);
    } catch (error) {
      return new HTTPErrorResponse(400, { message: error.message }, {});
    }
    return ok(appPlatformsSummaryToJSON(appPlatformsSummaryOf(windows)));
  }

  /*
   * The grouped trace read: every app of an environment by the attributes
   * that name it, or one app's revisions by its revision attribute.
   */
  if (url.pathname.endsWith("/telemetry/traces/analytics")) {
    const body = options.data || {};
    const groupBy = body.groupBy || [];
    const filters = body.attributes || {};
    fixture.analyticsRequests.push({
      groupBy,
      filters,
      entryOnly: body.entryOnly,
    });

    const revisionKey = groupBy.find((key) => {
      return /revision|version/.test(key);
    });
    if (revisionKey) {
      return ok({
        data: Object.entries(REVISION_SIGNALS).map(([value, signals]) => {
          return { groupValues: { [revisionKey]: value }, ...signals };
        }),
      });
    }

    const environment = ENVIRONMENTS.find((row) => {
      return (
        row.cloudPlatform === filters["resource.cloud.platform"] &&
        row.cloudRegion === filters["resource.cloud.region"]
      );
    });
    const rows = APPS.filter((row) => {
      return (
        environment &&
        row.cloudResourceId === environment._id &&
        APP_SIGNALS[row._id] &&
        Object.keys(row.telemetryAttributes)
          .map((key) => {
            return `resource.${key}`;
          })
          .sort()
          .join(",") === [...groupBy].sort().join(",")
      );
    }).map((row) => {
      const groupValues = {};
      for (const key of groupBy) {
        groupValues[key] = row.telemetryAttributes[key.slice(9)];
      }
      return { groupValues, ...APP_SIGNALS[row._id] };
    });
    return ok({ data: rows });
  }

  // The metrics search bar's attribute keys.
  if (url.pathname.endsWith("/telemetry/metrics/get-attributes")) {
    return ok({ attributes: ["resource.cloud.platform"] });
  }

  /*
   * The Logs and Traces tabs' explorers, for an environment that has sent
   * no logs or spans in the selected range: no attribute keys, no buckets,
   * no facet values.
   */
  if (/\/telemetry\/(logs|traces)\/get-attributes$/.test(url.pathname)) {
    return ok({ attributes: [] });
  }
  if (/\/telemetry\/(logs|traces)\/histogram$/.test(url.pathname)) {
    return ok({ buckets: [], bucketSizeInMinutes: 1 });
  }
  if (/\/telemetry\/(logs|traces)\/facets$/.test(url.pathname)) {
    return ok({ facets: {}, timedOutFacets: [] });
  }

  /*
   * What covers each of an app's recommended monitors, from the monitors
   * kept so far - none, until its Recommendations tab makes them.
   */
  const coverage = answerRecommendationCoverage({
    method,
    url,
    body: options.data,
    monitors: MONITORS,
  });
  if (coverage) {
    return coverage;
  }

  fixture.unhandled.push({ kind: "api", method, url: url.pathname });
  return new HTTPErrorResponse(404, { message: "Not modelled." }, {});
}

API.get = async (options) => {
  return handleApi("GET", options);
};
API.post = async (options) => {
  return handleApi("POST", options);
};
API.put = async (options) => {
  return handleApi("PUT", options);
};
API.delete = async (options) => {
  return handleApi("DELETE", options);
};
API.fetch = async (options) => {
  return handleApi(options.method || "GET", options);
};

function subscribe() {
  return () => {};
}
Realtime.listenToAnalyticsModelEvent = subscribe;
Realtime.listenToModelEvent = subscribe;

/*
 * ---------------------------------------------------------------------------
 * Router, as App.tsx mounts the route groups
 * ---------------------------------------------------------------------------
 */
const PAGE_PROPS = {
  pageRoute: RouteMap[PageMap.APP_PLATFORMS_OVERVIEW],
  currentProject: project,
  hasPaymentMethod: true,
};

function useNavigationHooks() {
  Navigation.setNavigateHook(useNavigate());
  Navigation.setLocation(useLocation());
  Navigation.setParams(useParams());
}

// A page the views link to that is not modelled: says where it is.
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

function CloudResourceView() {
  useNavigationHooks();
  return <CloudResourceViewLayout {...PAGE_PROPS} />;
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
          <span className="text-sm text-gray-500">Acme Apps</span>
        </div>
        <span data-testid="synthetic-banner" className="text-xs text-gray-500">
          Preview workspace · Synthetic data
        </span>
      </header>
      <Routes>
        <Route
          path={RouteMap[PageMap.APP_PLATFORMS_ROOT].toString()}
          element={<AppPlatformsRoutes {...PAGE_PROPS} />}
        />
        {/*
         * Cloud's view of one row: it reads the row's kind and forwards an
         * environment to App Platforms. Its tabs are not modelled.
         */}
        <Route
          path={`${RouteMap[PageMap.CLOUD_RESOURCE_VIEW].toString()}/*`}
          element={<CloudResourceView />}
        >
          <Route path="*" element={<StubPage />} />
        </Route>
        <Route path="*" element={<StubPage />} />
      </Routes>
    </>
  );
}

// As the Dashboard mounts it: navigations update synchronously.
createRoot(document.getElementById("root")).render(
  <BrowserRouter useTransitions={false}>
    <FixtureApp />
  </BrowserRouter>,
);
