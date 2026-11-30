/*
 * Offline fixture for the resource Overviews drawn with ResourceOverview,
 * where #5298's UI review finished their hero and their Details card: a
 * service's, a database's, a queue's and a serverless function's Overview,
 * each inside its production layout (ModelPage, its labels in the page's
 * header, the side menu) under its real RouteMap pattern. Only the data
 * boundary (ModelAPI, AnalyticsModelAPI, API, Realtime) and the signed-in
 * user are replaced. Every record is fabricated for an "Acme Commerce"
 * workspace.
 *
 * Scenarios are picked with query parameters, parsed once at load:
 *
 *   ?resource=  busy (default: a description, labels, many reported
 *               facts) | new (a name and nothing else reported) | long (a
 *               long service name, a description longer than two lines of
 *               a phone's hero, and long values that must wrap)
 *   ?lang=      de or fa reads the German or Persian locale file
 *   ?theme=     dark adds html.dark (handled by server.js)
 *   ?dir=       rtl lays the page out right to left
 *   ?callers=   the services that query the database and publish to or
 *               consume from the queue, in the cards that list them: none
 *               by default; busy (named services and one only its id names,
 *               more consumers than the table holds, so its footer counts
 *               them) | long (long names and big figures, to measure the
 *               table's columns with)
 *   ?security=  what Security Events read from the service's and the
 *               serverless function's own logs this week, on their Security
 *               cards (POST /security-case/resource-security): news (events
 *               and findings, the worst of them critical) | quiet (none).
 *               Left out, the project uses no Security Events and the cards
 *               draw nothing.
 *   ?openstack= instance | several: where the service runs on OpenStack
 *               (SuiteHelpers/OpenStackPlacement.js)
 *
 * Every read is recorded on window.__resourceOverviewsFixture: listRequests,
 * itemRequests, countRequests, aggregateRequests, apiRequests and unhandled
 * - anything the fixture does not model. The spec asserts `unhandled` is
 * empty.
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
import { followLanguageForDates } from "Common/UI/Utils/DateDisplayLanguage";
import { initReactI18next } from "react-i18next";
import { localeResources } from "../../SuiteHelpers/FixtureLocales";
import { answerRecommendationCoverage } from "../../SuiteHelpers/RecommendationCoverageAnswers";
import en from "../../../App/FeatureSet/Dashboard/src/Locales/en.json";
import ServiceLayout from "../../../App/FeatureSet/Dashboard/src/Pages/Service/View/Layout";
import ServiceOverview from "../../../App/FeatureSet/Dashboard/src/Pages/Service/View/Index";
import DatabaseLayout from "../../../App/FeatureSet/Dashboard/src/Pages/Database/View/Layout";
import DatabaseOverview from "../../../App/FeatureSet/Dashboard/src/Pages/Database/View/Overview";
import QueueLayout from "../../../App/FeatureSet/Dashboard/src/Pages/MessageQueue/View/Layout";
import QueueOverview from "../../../App/FeatureSet/Dashboard/src/Pages/MessageQueue/View/Overview";
import ServerlessLayout from "../../../App/FeatureSet/Dashboard/src/Pages/Serverless/View/Layout";
import ServerlessOverview from "../../../App/FeatureSet/Dashboard/src/Pages/Serverless/View/Overview";
import RouteMap from "../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import PageMap from "../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import Project from "Common/Models/DatabaseModels/Project";
import Color from "Common/Types/Color";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Includes from "Common/Types/BaseDatabase/Includes";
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
import { ARCHIVABLE_VALUE_TABLE_NAMES } from "Common/Utils/ArchivableValues";
import {
  MESSAGE_QUEUE_OPERATION_TYPE_ATTRIBUTE,
  MESSAGE_QUEUE_RECEIVE_OPERATION,
} from "../../../App/FeatureSet/Dashboard/src/Components/MessageQueue/MessageQueueTelemetryQueries";
import {
  getOpenStackPlacementScenario,
  getOpenStackPlacementsOfService,
} from "../../SuiteHelpers/OpenStackPlacement";
import { getUsedByRelations } from "Common/Types/UsedBy/UsedBy";

/*
 * ---------------------------------------------------------------------------
 * Scenario switches
 * ---------------------------------------------------------------------------
 */
const params = new URLSearchParams(window.location.search);

const RESOURCE = ["new", "long"].includes(params.get("resource"))
  ? params.get("resource")
  : "busy";
const LANGUAGE = ["de", "fa"].includes(params.get("lang"))
  ? params.get("lang")
  : "en";
const CALLERS = ["busy", "long"].includes(params.get("callers"))
  ? params.get("callers")
  : "none";
const OPENSTACK = getOpenStackPlacementScenario(params);
const SECURITY = ["news", "quiet"].includes(params.get("security"))
  ? params.get("security")
  : "none";

if (params.get("dir") === "rtl") {
  document.documentElement.dir = "rtl";
}

const GLOBAL_PERMISSIONS = [
  Permission.Public,
  Permission.User,
  Permission.CurrentUser,
];
const rolePermissions = [...GLOBAL_PERMISSIONS, Permission.ProjectOwner];

/*
 * ---------------------------------------------------------------------------
 * Ids, the clock and the records
 * ---------------------------------------------------------------------------
 */
const PROJECT_ID = "10000000-0000-4000-8000-000000000001";
const projectObjectId = new ObjectID(PROJECT_ID);

function uuid(prefix, number) {
  return `${prefix}-0000-4000-8000-${String(number).padStart(12, "0")}`;
}

const MINUTE = 60 * 1000;
const LOADED_AT = Date.now();

const SERVICE_ID = uuid("71000000", 1);
const DATABASE_ID = uuid("73000000", 1);
const QUEUE_ID = uuid("74000000", 1);
const FUNCTION_ID = uuid("77000000", 1);

const project = Object.assign(new Project(), {
  _id: PROJECT_ID,
  name: "Acme Commerce",
});

function label(number, name, color) {
  return {
    _id: uuid("72000000", number),
    name,
    color: Color.fromString(color),
  };
}

const LABELS = {
  busy: [
    label(1, "production", "#4f46e5"),
    label(2, "payments", "#059669"),
    label(3, "team-checkout", "#d97706"),
  ],
  new: [],
  long: [
    label(1, "production", "#4f46e5"),
    label(4, "inventory", "#0891b2"),
    label(5, "canary", "#dc2626"),
    label(6, "eu-west-2", "#7c3aed"),
    label(7, "owner: warehouse-platform-team", "#64748b"),
  ],
};

const DESCRIPTIONS = {
  busy: "Takes the basket to an order: prices it, reserves stock and charges the card.",
  new: undefined,
  long: "Reserves stock for every basket across the three EU warehouses, releases it when an order is cancelled, and reconciles the counts each night against the warehouse management system's own export.",
};

const SERVICES = {
  busy: {
    name: "checkout-api",
    telemetrySdkLanguage: "nodejs",
    runtimeName: "nodejs",
    runtimeVersion: "20.11.1",
    serviceVersion: "2.7.0",
    deploymentEnvironment: "production",
    serviceNamespace: "shop",
    cloudProvider: "aws",
    cloudPlatform: "aws_ecs",
    cloudRegion: "eu-west-1",
    cloudAccountId: "123456789012",
    techStack: ["NodeJS", "TypeScript"],
  },
  new: {
    name: "checkout-api",
    telemetrySdkLanguage: "nodejs",
    techStack: [],
  },
  long: {
    /*
     * As a Kubernetes rollout names a service: too long to share a laptop's
     * hero row with the controls.
     */
    name: "inventory-reservation-service-eu-west-2-canary-blue",
    telemetrySdkLanguage: "java",
    runtimeName: "OpenJDK Runtime Environment",
    runtimeVersion: "21.0.2+13-LTS-58",
    serviceVersion: "2026.10.25-build.4821-sha.6f3c2a91d8b7",
    deploymentEnvironment: "production-eu-west-2-canary",
    serviceNamespace: "com.acme-commerce.inventory.reservations",
    cloudProvider: "gcp",
    cloudPlatform: "gcp_kubernetes_engine",
    cloudRegion: "europe-west2",
    cloudAccountId: "acme-commerce-inventory-prod-4821",
    techStack: ["Java", "Kotlin", "Shell"],
  },
};

const service = {
  _id: SERVICE_ID,
  projectId: PROJECT_ID,
  description: DESCRIPTIONS[RESOURCE],
  labels: LABELS[RESOURCE],
  lastSeenAt: new Date(LOADED_AT - MINUTE),
  otelCollectorStatus: RESOURCE === "new" ? undefined : "connected",
  isArchived: false,
  ...SERVICES[RESOURCE],
};

const database = {
  _id: DATABASE_ID,
  projectId: PROJECT_ID,
  name: RESOURCE === "long" ? "inventory-reservations-primary" : "orders-db",
  description: DESCRIPTIONS[RESOURCE],
  labels: LABELS[RESOURCE],
  dbSystem: "postgresql",
  dbVersion: RESOURCE === "new" ? undefined : "16.4",
  serverAddress: "orders-db.internal",
  serverPort: 5432,
  // Found in the queries its applications send: "Application traces".
  discoverySource: RESOURCE === "new" ? undefined : "client-spans",
  otelCollectorStatus: undefined,
  collectorLastSeenAt: undefined,
  agentVersion: undefined,
  lastSeenAt: new Date(LOADED_AT - MINUTE),
  memberEntityKeys: [],
  instanceCount: 1,
  isArchived: false,
};

const databaseEndpoints =
  RESOURCE === "new"
    ? []
    : [
        {
          _id: uuid("75000000", 1),
          databaseServerId: DATABASE_ID,
          endpoint:
            RESOURCE === "long"
              ? "inventory-reservations-primary.c9akciq32.eu-west-2.rds.amazonaws.com:5432"
              : "orders-db.internal:5432",
          isPrimary: true,
        },
      ];

const queue = {
  _id: QUEUE_ID,
  projectId: PROJECT_ID,
  name:
    RESOURCE === "long"
      ? "orders.v2.checkout-completed.eu-west-2"
      : "orders.checkout-completed",
  description: DESCRIPTIONS[RESOURCE],
  labels: LABELS[RESOURCE],
  // system|broker scope|destination, as ingest identifies a queue.
  queueIdentifier:
    RESOURCE === "long"
      ? "kafka||orders.v2.checkout-completed.eu-west-2.dead-letter"
      : "kafka||orders.checkout-completed",
  messagingSystem: "kafka",
  destinationName:
    RESOURCE === "long"
      ? "orders.v2.checkout-completed.eu-west-2.dead-letter"
      : "orders.checkout-completed",
  brokerScope: undefined,
  brokerAddress: RESOURCE === "new" ? undefined : "kafka-1.internal:9092",
  discoverySource: RESOURCE === "new" ? undefined : "traces",
  lastSeenAt: new Date(LOADED_AT - MINUTE),
  brokerMetricsLastSeenAt: undefined,
  isArchived: false,
};

/*
 * A serverless function as the OpenTelemetry Lambda layer reports one: its
 * faas.name, its cloud and its runtime, and the instances it ran on. Like a
 * service, it has no name or address an event would name it by: Security
 * Events tells about it by the events read from its own logs (?security=).
 */
const FUNCTIONS = {
  busy: {
    name: "checkout-webhook",
    functionIdentifier: "checkout-webhook",
    cloudPlatform: "aws_lambda",
    cloudProvider: "aws",
    cloudRegion: "eu-west-1",
    cloudAccountId: "123456789012",
    functionVersion: "$LATEST",
    runtimeName: "nodejs",
    runtimeVersion: "20.x",
    agentVersion: "0.12.0",
    otelCollectorStatus: "connected",
  },
  new: {
    name: "checkout-webhook",
    functionIdentifier: "checkout-webhook",
  },
  long: {
    name: "inventory-reservation-expiry-sweeper-eu-west-2-canary",
    functionIdentifier:
      "projects/acme-commerce-inventory-prod-4821/locations/europe-west2/functions/inventory-reservation-expiry-sweeper-eu-west-2-canary",
    cloudPlatform: "gcp_cloud_functions",
    cloudProvider: "gcp",
    cloudRegion: "europe-west2",
    cloudAccountId: "acme-commerce-inventory-prod-4821",
    functionVersion: "2026.10.25-build.4821",
    runtimeName: "python",
    runtimeVersion: "3.12.4",
    agentVersion: "0.12.0",
    otelCollectorStatus: "connected",
  },
};

const serverlessFunction = {
  _id: FUNCTION_ID,
  projectId: PROJECT_ID,
  description: DESCRIPTIONS[RESOURCE],
  labels: LABELS[RESOURCE],
  lastSeenAt: new Date(LOADED_AT - MINUTE),
  isArchived: false,
  ...FUNCTIONS[RESOURCE],
};

// The instances it ran on: none yet for a new function.
const INSTANCE_COUNTS = { busy: 3, new: 0, long: 12 };
const serverlessInstances = [];
for (let index = 1; index <= INSTANCE_COUNTS[RESOURCE]; index++) {
  serverlessInstances.push({
    _id: uuid("78000000", index),
    projectId: PROJECT_ID,
    serverlessFunctionId: FUNCTION_ID,
    instanceName: `2026/11/02/[$LATEST]${String(index).padStart(32, "0")}`,
    lastSeenAt: new Date(LOADED_AT - MINUTE),
  });
}

/*
 * The records Security Events tells about by the events read from their own
 * logs, by kind and id, and the name the server answers with.
 */
const LOG_SOURCE_NAMES = {
  [`Service:${SERVICE_ID}`]: SERVICES[RESOURCE].name,
  [`ServerlessFunction:${FUNCTION_ID}`]: FUNCTIONS[RESOURCE].name,
};

/*
 * ---------------------------------------------------------------------------
 * The services that call the database and use the queue (?callers=)
 * ---------------------------------------------------------------------------
 *
 * Each is a Service row the cards' name lookup finds - but for the one only
 * its id names, as a service deleted since its spans were written - with
 * its spans over the whole window: how many, how many failed, and their
 * p95 in nanoseconds, as the grouped aggregates answer them.
 */
const MILLISECOND_IN_NANOSECONDS = 1000 * 1000;

function caller(number, name, spans, failed, p95Ms) {
  return {
    id: uuid("76000000", number),
    name,
    spans,
    failed,
    p95: p95Ms * MILLISECOND_IN_NANOSECONDS,
  };
}

const CALLER_SIDES = {
  none: { producers: [], consumers: [], database: [] },
  busy: {
    producers: [
      caller(1, "checkout-api", 1240, 12, 3.3),
      caller(2, "orders-api", 312, 0, 1.8),
    ],
    // Twelve: the table holds the busiest ten and its footer counts all.
    consumers: [
      caller(3, "fulfillment-worker", 1180, 4, 42),
      caller(4, "email-notifier", 960, 31, 118),
      caller(5, "analytics-ingest", 3020, 0, 7.5),
      caller(6, "loyalty-points", 410, 2, 64),
      caller(7, "fraud-screening", 1240, 18, 260),
      caller(8, "invoice-renderer", 210, 0, 1840),
      caller(9, "search-indexer", 1900, 0, 12),
      caller(10, "warehouse-sync", 640, 9, 95),
      caller(11, "recommendations", 820, 0, 33),
      caller(12, "audit-trail", 1240, 0, 2.1),
      caller(13, "tax-reporting", 95, 0, 410),
      // A service deleted since: only its id names it.
      { ...caller(14, null, 120, 0, 18) },
    ],
    database: [
      caller(1, "checkout-api", 18200, 41, 4.2),
      caller(15, "inventory-reservations", 9400, 0, 11),
      caller(2, "orders-api", 2600, 3, 2.7),
    ],
  },
  long: {
    producers: [
      caller(
        16,
        "inventory-reservation-service-eu-west-2-canary-blue",
        1234567,
        23456,
        1234.5,
      ),
      caller(1, "checkout-api", 98765, 0, 3.3),
    ],
    consumers: [
      caller(
        17,
        "order-fulfillment-orchestrator-eu-west-2-canary-green",
        2345678,
        123456,
        12480,
      ),
      caller(3, "fulfillment-worker", 1180, 4, 42),
    ],
    database: [
      caller(
        16,
        "inventory-reservation-service-eu-west-2-canary-blue",
        12345678,
        345678,
        1234.5,
      ),
      caller(1, "checkout-api", 18200, 41, 4.2),
    ],
  },
};

const callerServices = [];
for (const side of Object.values(CALLER_SIDES[CALLERS])) {
  for (const row of side) {
    if (
      row.name &&
      !callerServices.some((service) => {
        return service._id === row.id;
      })
    ) {
      callerServices.push({
        _id: row.id,
        projectId: PROJECT_ID,
        name: row.name,
        isArchived: false,
      });
    }
  }
}

/*
 * Which cards a grouped span aggregate is for, by the spans it asks for
 * (MessageQueueTelemetryQueries' populations, DatabaseServerTelemetryQueries'
 * client spans): the queue's producer spans, its consumer spans (not the
 * SQS receives), or the database's client spans. A queue's client sends
 * and receives are none of the fixture's callers.
 */
function callerSideOf(query) {
  const attributes = query.attributes || {};
  if (query.kind === "SPAN_KIND_PRODUCER") {
    return "producers";
  }
  if (query.kind === "SPAN_KIND_CONSUMER") {
    return attributes[MESSAGE_QUEUE_OPERATION_TYPE_ATTRIBUTE] ===
      MESSAGE_QUEUE_RECEIVE_OPERATION
      ? null
      : "consumers";
  }
  if (query.kind === "SPAN_KIND_CLIENT" && !query.attributes) {
    return "database";
  }
  return null;
}

// The grouped rows the server answers: one per service, its value.
function callerRows(query, aggregationType) {
  const side = callerSideOf(query || {});
  if (!side) {
    return [];
  }
  return CALLER_SIDES[CALLERS][side].map((row) => {
    let value = row.spans;
    if (aggregationType === "P95") {
      value = row.p95;
    } else if (query.statusCode !== undefined) {
      value = row.failed;
    }
    return { primaryEntityId: row.id, value };
  });
}

/*
 * ---------------------------------------------------------------------------
 * The data boundary
 * ---------------------------------------------------------------------------
 */
const fixture = {
  listRequests: [],
  itemRequests: [],
  countRequests: [],
  aggregateRequests: [],
  apiRequests: [],
  unhandled: [],
  dataset: {
    projectId: PROJECT_ID,
    serviceId: SERVICE_ID,
    databaseId: DATABASE_ID,
    queueId: QUEUE_ID,
    serverlessFunctionId: FUNCTION_ID,
    resource: RESOURCE,
  },
};
window.__resourceOverviewsFixture = fixture;

function serialize(value) {
  return JSON.parse(JSON.stringify(value === undefined ? null : value));
}

function tableName(modelType) {
  return new modelType().tableName;
}

function plain(value) {
  if (value instanceof ObjectID) {
    return value.toString();
  }
  return value;
}

// A query's plain values and its Includes must match, as the server would.
function matches(record, query) {
  for (const [field, wanted] of Object.entries(query || {})) {
    if (field === "projectId") {
      continue;
    }
    if (wanted instanceof Includes) {
      const allowed = new Set(
        wanted.values.map((entry) => {
          return String(plain(entry));
        }),
      );
      if (!allowed.has(String(plain(record[field])))) {
        return false;
      }
      continue;
    }
    const value = plain(wanted);
    if (
      typeof value !== "string" &&
      typeof value !== "boolean" &&
      typeof value !== "number"
    ) {
      continue;
    }
    if (String(record[field] ?? "") !== String(value)) {
      return false;
    }
  }
  return true;
}

const store = {
  Service: [service, ...callerServices],
  ServiceCustomField: [],
  CloudApp: [],
  InventoryItem: [],
  DataStore: [],
  CloudResource: [],
  DatabaseServer: [database],
  DatabaseServerEndpoint: databaseEndpoints,
  MessageQueue: [queue],
  ServerlessFunction: [serverlessFunction],
  ServerlessFunctionInstance: serverlessInstances,
  // The activity cards' states and counts: nothing open here.
  IncidentState: [
    { _id: uuid("50000000", 1), name: "Identified", order: 1 },
    {
      _id: uuid("50000000", 2),
      name: "Resolved",
      order: 2,
      isResolvedState: true,
    },
  ],
  AlertState: [
    { _id: uuid("51000000", 1), name: "Created", order: 1 },
    {
      _id: uuid("51000000", 2),
      name: "Resolved",
      order: 2,
      isResolvedState: true,
    },
  ],
  ScheduledMaintenanceState: [
    { _id: uuid("54000000", 1), name: "Scheduled", order: 1 },
    {
      _id: uuid("54000000", 2),
      name: "Completed",
      order: 2,
      isResolvedState: true,
      isEndedState: true,
    },
  ],
  Incident: [],
  Alert: [],
  ScheduledMaintenance: [],
  /*
   * What the Recommendations menu item weighs: no monitors (the coverage it
   * asks the server for), nothing dismissed.
   */
  Monitor: [],
  RecommendationDismissal: [],
  // The service's notes for OneUptime AI (#7672): the team wrote none yet.
  ServiceAINote: [],
};

for (const name of ARCHIVABLE_VALUE_TABLE_NAMES) {
  for (const record of store[name] || []) {
    if (record.isArchived === undefined) {
      record.isArchived = false;
    }
  }
}

// In the order the server sorts them: by each sort field, in turn.
function sortRecords(records, sort) {
  const fields = Object.entries(sort || {});
  return [...records].sort((left, right) => {
    for (const [field, order] of fields) {
      const a = String(left[field] ?? "");
      const b = String(right[field] ?? "");
      if (a !== b) {
        const ascending = a < b ? -1 : 1;
        return String(order).toLowerCase().startsWith("desc")
          ? -ascending
          : ascending;
      }
    }
    return 0;
  });
}

function rows(modelType, query, sort) {
  const name = tableName(modelType);
  if (!store[name]) {
    return null;
  }
  return sortRecords(
    store[name].filter((record) => {
      return matches(record, query);
    }),
    sort,
  ).map((record) => {
    return Object.assign(new modelType(), record);
  });
}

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
  return "sam@acme-commerce.example";
};
PermissionUtil.getAllPermissions = () => {
  return [...rolePermissions];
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
    permissions: rolePermissions
      .filter((permission) => {
        return !GLOBAL_PERMISSIONS.includes(permission);
      })
      .map((permission) => {
        return { _type: "UserPermission", permission, labelIds: [] };
      }),
  };
};
ProjectUtil.getCurrentProjectId = () => {
  return projectObjectId;
};
ProjectUtil.getCurrentProject = () => {
  return project;
};
ModelAPI.getCommonHeaders = () => {
  return { tenantid: PROJECT_ID };
};

ModelAPI.getList = async (options) => {
  const modelName = tableName(options.modelType);
  fixture.listRequests.push({
    modelName,
    query: serialize(options.query),
    limit: options.limit,
  });

  const data = rows(options.modelType, options.query, options.sort);
  if (!data) {
    fixture.unhandled.push({ kind: "getList", modelName });
    return { data: [], count: 0, skip: 0, limit: 0 };
  }
  return { data, count: data.length, skip: 0, limit: options.limit || 10 };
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
  const modelName = tableName(options.modelType);
  const id = plain(options.id);
  fixture.itemRequests.push({ modelName, id });

  if (!store[modelName]) {
    fixture.unhandled.push({ kind: "getItem", modelName });
    return null;
  }

  const record = store[modelName].find((candidate) => {
    return candidate._id === id;
  });

  return record ? Object.assign(new options.modelType(), record) : null;
};

/*
 * Telemetry: the tiles and charts read their series from aggregates. Each
 * answers a smooth series over the last half hour, the same whatever was
 * asked: the hero and the Details card are what this fixture is about.
 */
AnalyticsModelAPI.getList = async (options) => {
  const modelName = tableName(options.modelType);
  fixture.listRequests.push({ modelName, query: serialize(options.query) });
  fixture.unhandled.push({ kind: "analytics.getList", modelName });
  return { data: [], count: 0, skip: 0, limit: 0 };
};

AnalyticsModelAPI.count = async (modelType) => {
  fixture.unhandled.push({
    kind: "analytics.count",
    modelName: tableName(modelType),
  });
  return 0;
};

AnalyticsModelAPI.aggregate = async (options) => {
  const modelName = tableName(options.modelType);
  const aggregateBy = options.aggregateBy || {};
  const query = aggregateBy.query || {};
  fixture.aggregateRequests.push({
    modelName,
    name: typeof query.name === "string" ? query.name : null,
  });

  // The cards that list services: one row per service (?callers=).
  if (aggregateBy.groupBy && aggregateBy.groupBy.primaryEntityId) {
    return { data: callerRows(query, aggregateBy.aggregationType) };
  }

  const data = [];
  for (let step = 30; step >= 0; step--) {
    data.push({
      timestamp: new Date(LOADED_AT - step * MINUTE).toISOString(),
      value: 40 + 12 * Math.sin(step / 4),
    });
  }
  return { data };
};

function ok(data) {
  return new HTTPResponse(200, data, {});
}

/*
 * What refers to the record a page is about ("Used by", #6813): GET
 * /used-by/:recordKind/:recordId, answered as UsedByService answers for a
 * record nothing refers to - every relation of the kind, each empty - so
 * the page's Used by card says what to do next.
 */
function usedByNothing(url) {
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

async function handleApi(method, options) {
  const url = options.url.toString();
  const parsed = new URL(url, window.location.origin);
  const body = serialize(options.data) || {};
  fixture.apiRequests.push({ method, url: parsed.pathname, body });

  // The tables of this database that Data Observability watches: none here.
  if (
    method === "POST" &&
    parsed.pathname.endsWith("/data-observability/stores/of-database-server")
  ) {
    return ok({ stores: [] });
  }

  // ServiceRuntimeCard's topology lookup (#11677): no runs-on edges here.
  if (
    method === "POST" &&
    parsed.pathname.endsWith("/telemetry/topology/entity/all-time")
  ) {
    return ok({ entity: null, sections: {} });
  }

  // The logs and exceptions charts: nothing in this half hour.
  if (
    method === "POST" &&
    (parsed.pathname.endsWith("/telemetry/logs/histogram") ||
      parsed.pathname.endsWith("/telemetry/exceptions/histogram"))
  ) {
    return ok({ buckets: [], bucketSizeInMinutes: 1 });
  }

  // Where the service runs on OpenStack. Most services are on no cloud, and say nothing.
  if (
    method === "POST" &&
    parsed.pathname.includes("/openstack-resource/placement-of-service/")
  ) {
    return ok(getOpenStackPlacementsOfService(OPENSTACK));
  }

  /*
   * The Security card. Without ?security= this project uses no Security
   * Events, as the server says when no event arrived this week, so the card
   * draws nothing. With it, the service and the serverless function are
   * told about by the events read from their own logs, as the server tells
   * them: no values of their own to name them by, so no open cases and no
   * risk (ResourceSecurity).
   */
  if (
    method === "POST" &&
    parsed.pathname.endsWith("/security-case/resource-security")
  ) {
    const name = LOG_SOURCE_NAMES[`${body.kind}:${body.id}`];
    const isLogSource = name !== undefined;
    const news = SECURITY === "news" && isLogSource;

    return ok({
      kind: body.kind,
      id: body.id,
      name: isLogSource ? name : "",
      isInUse: SECURITY !== "none",
      windowDays: 7,
      values: [],
      isSearchedByLogs: isLogSource,
      entity: null,
      eventCount: news ? 312 : 0,
      findingCount: news ? 3 : 0,
      maxSeverityId: news ? 5 : 0,
      lastSeen: news ? new Date(LOADED_AT - 40 * MINUTE).toISOString() : null,
      openCases: null,
      risk: null,
    });
  }

  /*
   * The database's AI agent card: no AI agent yet, as the server answers
   * for a database nobody connected one to.
   */
  if (
    method === "POST" &&
    parsed.pathname.endsWith("/resource-ai-access/status")
  ) {
    return ok({
      resourceType: body.resourceType,
      resourceId: body.resourceId,
      resourceName: database.name,
      isAiInvestigationEnabled: true,
      aiRemediationMode: "Disabled",
      aiCommandAllowlist: [],
      agent: null,
      gaps: [
        {
          code: "ai_agent_not_connected",
          title: "No AI agent is connected",
          nextStep: "Connect the OneUptime Database Agent.",
          blocksInvestigation: true,
          blocksRemediation: true,
        },
      ],
      isInvestigationReady: false,
      isRemediationReady: false,
    });
  }

  // What refers to the service (its Used by card).
  if (method === "GET" && parsed.pathname.includes("/used-by/")) {
    return ok(usedByNothing(parsed.pathname));
  }

  /*
   * What OneUptime AI learned about the service (#7672, GET
   * /service-knowledge/:serviceId), as the server answers for a service with
   * no resolved incident or alert to learn from: no failures yet.
   */
  if (method === "GET" && parsed.pathname.includes("/service-knowledge/")) {
    return ok({
      serviceId: parsed.pathname.split("/service-knowledge/")[1].split("/")[0],
      failures: [],
    });
  }

  // Which recommended monitors the resource has already, from the project's monitors.
  const coverage = answerRecommendationCoverage({
    method,
    url,
    body,
    monitors: store.Monitor,
  });
  if (coverage) {
    return coverage;
  }

  fixture.unhandled.push({ kind: "api", method, url: parsed.pathname });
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
    english: en,
    loaders: LOCALE_LOADERS,
  }),
  interpolation: { escapeValue: false },
});
// Dates in the reader's language ("vor 2 Stunden"), as Utils/i18n.ts sets them.
followLanguageForDates(i18next);
document.documentElement.lang = LANGUAGE;

/*
 * ---------------------------------------------------------------------------
 * Router
 * ---------------------------------------------------------------------------
 */
function pageProps(pageKey) {
  return {
    pageRoute: RouteMap[pageKey],
    currentProject: project,
    hasPaymentMethod: true,
  };
}

function useNavigationHooks() {
  Navigation.setNavigateHook(useNavigate());
  Navigation.setLocation(useLocation());
  Navigation.setParams(useParams());
}

function withNavigation(Component, pageKey) {
  return function NavigatedPage() {
    useNavigationHooks();
    return <Component {...pageProps(pageKey)} />;
  };
}

const VIEWS = [
  [ServiceLayout, ServiceOverview, PageMap.SERVICE_VIEW],
  [DatabaseLayout, DatabaseOverview, PageMap.DATABASE_SERVER_VIEW],
  [QueueLayout, QueueOverview, PageMap.MESSAGE_QUEUE_VIEW],
  [ServerlessLayout, ServerlessOverview, PageMap.SERVERLESS_FUNCTION_VIEW],
].map(([Layout, Overview, pageKey]) => {
  return {
    key: String(pageKey),
    path: RouteMap[pageKey].toString(),
    Layout: withNavigation(Layout, pageKey),
    Page: withNavigation(Overview, pageKey),
  };
});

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
          <span className="text-sm text-gray-500">Acme Commerce</span>
        </div>
        <span data-testid="synthetic-banner" className="text-xs text-gray-500">
          Preview workspace · Synthetic data
        </span>
      </header>
      <Routes>
        {VIEWS.map((view) => {
          return (
            <Route key={view.key} element={<view.Layout />}>
              <Route path={view.path} element={<view.Page />} />
            </Route>
          );
        })}
        <Route path="*" element={<StubPage />} />
      </Routes>
    </>
  );
}

/*
 * Navigates as the Dashboard does (its src/Index.tsx): each navigation renders
 * at once, not in a React transition (Tests/Ops/E2EFixtureRouters).
 */
createRoot(document.getElementById("root")).render(
  <BrowserRouter useTransitions={false}>
    <FixtureApp />
  </BrowserRouter>,
);
