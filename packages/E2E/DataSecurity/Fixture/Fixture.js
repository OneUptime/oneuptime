/*
 * Offline fixture for Data Security.
 *
 * The product's real route tree (Routes/DataSecurityRoutes: the product's
 * layout and side menu, a data store's and an issue's own layouts, every
 * page) is mounted under its real RouteMap pattern. Only the data boundary
 * (ModelAPI, API, Realtime) and the signed-in user are replaced, by
 * in-memory tables of a synthetic "Acme Commerce" project: four data stores
 * (a public S3 bucket of customer exports, an RDS database, a warehouse and
 * a service's logs), their findings, access and scans, five issues, and
 * each store's and issue's timeline.
 *
 * Scenarios, parsed once per page load:
 *
 *   ?lang=     en (default) | de | fa. The Dashboard's own locale files,
 *              with the production helpers that set <html lang> and
 *              <html dir> and write dates in the reader's language.
 *   ?theme=    dark adds html.dark (handled by server.js).
 *   ?role=     owner (default) | viewer. A viewer holds Security Viewer
 *              only: it reads everything and changes nothing.
 *   ?response= on (default) | off. Whether the bucket's cloud connection
 *              has "Data security response" on: off, Fix it from here
 *              says what to turn on, and links to the connection.
 *   ?data=     default | empty | busy. "empty" is a new project: no cloud
 *              connection and nothing found yet. "busy" adds 26 stores
 *              with long names, and an open issue or two on each.
 *   ?fail=     reads: every read fails, as when the API is down, so each
 *              page shows how it says so.
 *
 * Every read and write is recorded on window.__dataSecurityFixture:
 * getItemRequests, listRequests, countRequests (a grouped count with its
 * groupBy), apiRequests, updates, creates, and unhandled - anything the
 * fixture does not model. The spec asserts what it expects there.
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
import { followLanguageForPage } from "Common/UI/Utils/PageLanguage";
import { followLanguageForDates } from "Common/UI/Utils/DateDisplayLanguage";
import EN from "../../../App/FeatureSet/Dashboard/src/Locales/en.json";
import { localeResources } from "../../SuiteHelpers/FixtureLocales";
import DataSecurityRoutes from "../../../App/FeatureSet/Dashboard/src/Routes/DataSecurityRoutes";
import RouteMap from "../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import PageMap from "../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import AlertSeverity from "Common/Models/DatabaseModels/AlertSeverity";
import CloudConnection from "Common/Models/DatabaseModels/CloudConnection";
import CodeRepository from "Common/Models/DatabaseModels/CodeRepository";
import DataSecurityCheckSetting from "Common/Models/DatabaseModels/DataSecurityCheckSetting";
import DataSecurityCustomDataType from "Common/Models/DatabaseModels/DataSecurityCustomDataType";
import DataSecurityFlow from "Common/Models/DatabaseModels/DataSecurityFlow";
import AutoRemediationRule from "Common/Models/DatabaseModels/AutoRemediationRule";
import DataSecurityAiDecision from "Common/Models/DatabaseModels/DataSecurityAiDecision";
import DataSecurityAiProposal from "Common/Models/DatabaseModels/DataSecurityAiProposal";
import DataSecurityIssue from "Common/Models/DatabaseModels/DataSecurityIssue";
import DataSecurityIssueFeed, {
  DataSecurityIssueFeedEventType,
} from "Common/Models/DatabaseModels/DataSecurityIssueFeed";
import DataSecurityIssuePullRequest from "Common/Models/DatabaseModels/DataSecurityIssuePullRequest";
import DataSecurityResidencyRule from "Common/Models/DatabaseModels/DataSecurityResidencyRule";
import DataSecurityScan from "Common/Models/DatabaseModels/DataSecurityScan";
import DataSecuritySetting from "Common/Models/DatabaseModels/DataSecuritySetting";
import DataStore from "Common/Models/DatabaseModels/DataStore";
import DataStoreAccess from "Common/Models/DatabaseModels/DataStoreAccess";
import DataSecurityIdentity from "Common/Models/DatabaseModels/DataSecurityIdentity";
import DataStoreFeed, {
  DataStoreFeedEventType,
} from "Common/Models/DatabaseModels/DataStoreFeed";
import DataStoreFinding from "Common/Models/DatabaseModels/DataStoreFinding";
import DataStoreLabelRule from "Common/Models/DatabaseModels/DataStoreLabelRule";
import DataStoreOwnerRule from "Common/Models/DatabaseModels/DataStoreOwnerRule";
import DataStoreOwnerTeam from "Common/Models/DatabaseModels/DataStoreOwnerTeam";
import DataStoreOwnerUser from "Common/Models/DatabaseModels/DataStoreOwnerUser";
import IncidentSeverity from "Common/Models/DatabaseModels/IncidentSeverity";
import Label from "Common/Models/DatabaseModels/Label";
import Probe from "Common/Models/DatabaseModels/Probe";
import Project from "Common/Models/DatabaseModels/Project";
import TeamMember from "Common/Models/DatabaseModels/TeamMember";
import User from "Common/Models/DatabaseModels/User";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import GreaterThanOrEqual from "Common/Types/BaseDatabase/GreaterThanOrEqual";
import Includes from "Common/Types/BaseDatabase/Includes";
import IsNull from "Common/Types/BaseDatabase/IsNull";
import NotEqual from "Common/Types/BaseDatabase/NotEqual";
import NotNull from "Common/Types/BaseDatabase/NotNull";
import Search from "Common/Types/BaseDatabase/Search";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import {
  Blue500,
  Gray500,
  Green500,
  Purple500,
  Red500,
  Yellow500,
} from "Common/Types/BrandColors";
import { CloudProvider } from "Common/Types/Cloud/CloudPlatform";
import {
  DATA_SECURITY_FIELD_KEY,
  DATA_SECURITY_RESPONSE_FIELD_KEY,
} from "Common/Types/CloudConnection/CloudConnectionCatalog";
import {
  COUNT_BY_GROUP_MAX_GROUPS,
  parseCountByGroupColumns,
} from "Common/Types/Database/CountByGroup";
import {
  ALL_COMPLIANCE_FRAMEWORKS,
  COMPLIANCE_FRAMEWORK_INFO,
} from "Common/Types/DataSecurity/ComplianceFramework";
import { scoreComplianceFramework } from "Common/Types/DataSecurity/ComplianceRequirementCatalog";
import DataCategory, {
  isPersonalDataCategory,
} from "Common/Types/DataSecurity/DataCategory";
import DataSecurityIssueStatus from "Common/Types/DataSecurity/DataSecurityIssueStatus";
import {
  DataStoreAccessLevel,
  DataStorePrincipalType,
} from "Common/Types/DataSecurity/DataStoreAccess";
import DataStoreEnvironment from "Common/Types/DataSecurity/DataStoreEnvironment";
import {
  DataStoreKind,
  TELEMETRY_DATA_STORE_KINDS,
} from "Common/Types/DataSecurity/DataStoreKind";
import { DataStoreExposure } from "Common/Types/DataSecurity/DataStorePosture";
import DataSensitivity from "Common/Types/DataSecurity/DataSensitivity";
import {
  getRiskScore,
  moreSevere,
} from "Common/Types/DataSecurity/DataSecurityRisk";
import { getDataSecurityCheck } from "Common/Types/DataSecurity/DataSecurityCheckCatalog";
import { getBuiltInDataType } from "Common/Types/DataSecurity/DataTypeCatalog";
import {
  getScrubTarget,
  ScrubbedField,
} from "Common/Types/DataSecurity/TelemetryScrubTarget";
import LogScrubAction from "Common/Types/Log/LogScrubAction";
import LogScrubField from "Common/Types/Log/LogScrubField";
import LogScrubPatternType from "Common/Types/Log/LogScrubPatternType";
import { DATA_TYPE_OF_SCRUB_PATTERN_TYPE } from "Common/Types/Telemetry/ScrubRule";
import { SCRUB_RULES_HIDING_ADDRESSES_API_PATH } from "Common/Types/Telemetry/ScrubRuleAddresses";
import {
  getEmptyTelemetryFieldReadersByKind,
  TelemetryFieldPart,
  TelemetryFieldReaderKind,
  TelemetryFieldUse,
} from "Common/Types/Telemetry/TelemetryFieldReaders";
import {
  DATA_SECURITY_API_ROUTES,
  DataSecurityResponseUnavailableReason,
} from "Common/Types/DataSecurity/DataSecurityApiTypes";
import AutoRemediationTriggerEntity from "Common/Types/AutoRemediation/AutoRemediationTriggerEntity";
import {
  DataSecurityAiAskReason,
  DataSecurityAiAutonomy,
  DataSecurityAiChangeSafety,
  DataSecurityAiProposalKind,
  DataSecurityAiProposalStatus,
  DataSecurityAiWork,
} from "Common/Types/DataSecurity/DataSecurityAi";
import {
  DataSecurityAiDecisionReason,
  DataSecurityAiIssueSkipReason,
} from "Common/Types/DataSecurity/DataSecurityAiDecision";
import {
  DataSecurityResponseAction,
  getDataSecurityResponseActions,
} from "Common/Types/DataSecurity/DataSecurityResponseAction";
import {
  DATA_SECURITY_ANALYSIS_VERSION,
  DataSecurityAiVerdict,
  DataSecurityAnalysisFactKind,
  DataSecurityRecency,
} from "Common/Types/DataSecurity/DataSecurityIssueAnalysis";
import Email from "Common/Types/Email";
import Name from "Common/Types/Name";
import ObjectID from "Common/Types/ObjectID";
import Permission from "Common/Types/Permission";
import SecuritySeverity from "Common/Types/SecuritySeverity";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import PermissionUtil from "Common/UI/Utils/Permission";
import ProjectUtil from "Common/UI/Utils/Project";
import Realtime from "Common/UI/Utils/Realtime";
import UserUtil from "Common/UI/Utils/User";

const PROJECT_ID = "10000000-0000-4000-8000-000000000001";

const params = new URLSearchParams(window.location.search);
const language = ["de", "fa"].includes(params.get("lang"))
  ? params.get("lang")
  : "en";
const role = params.get("role") === "viewer" ? "viewer" : "owner";
const isResponseOn = params.get("response") !== "off";
const dataSet = ["empty", "busy"].includes(params.get("data"))
  ? params.get("data")
  : "default";
const isFailing = params.get("fail") === "reads";
// ?ai=on: OneUptime AI has proposed, made and left alone (Data Security → AI).
const isAiOn = params.get("ai") === "on";
const rolePermissions =
  role === "viewer"
    ? [Permission.SecurityViewer]
    : [Permission.ProjectOwner, Permission.SecurityAdmin];

// The spec pins the browser clock here.
const NOW = new Date("2026-10-27T12:00:00.000Z");
const MINUTE = 60 * 1000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

function ago(milliseconds) {
  return new Date(NOW.getTime() - milliseconds);
}

function uuid(prefix, number) {
  return `${prefix}-0000-4000-8000-${String(number).padStart(12, "0")}`;
}

const ID = {
  user: (n) => uuid("80000000", n),
  store: (n) => uuid("20000000", n),
  issue: (n) => uuid("30000000", n),
  finding: (n) => uuid("40000000", n),
  access: (n) => uuid("50000000", n),
  scan: (n) => uuid("60000000", n),
  feed: (n) => uuid("70000000", n),
  connection: (n) => uuid("90000000", n),
  flow: (n) => uuid("a0000000", n),
  setting: (n) => uuid("b0000000", n),
  owner: (n) => uuid("c0000000", n),
  // The security case, alert and incident the Critical issue started.
  securityCase: (n) => uuid("d0000000", n),
  alert: (n) => uuid("e0000000", n),
  incident: (n) => uuid("f0000000", n),
  identity: (n) => uuid("1a000000", n),
  // The checkout service, whose logs are a store.
  service: (n) => uuid("1b000000", n),
  // OneUptime AI's proposals and decisions on the issues.
  proposal: (n) => uuid("1d000000", n),
  rule: (n) => uuid("1f000000", n),
  decision: (n) => uuid("1e000000", n),
};

const fixture = {
  now: NOW.toISOString(),
  ids: {
    project: PROJECT_ID,
    bucket: ID.store(1),
    database: ID.store(2),
    warehouse: ID.store(3),
    logs: ID.store(4),
    checkoutService: ID.service(1),
    emailInLogsFinding: ID.finding(3),
    ipInLogsFinding: ID.finding(8),
    phoneInLogsFinding: ID.finding(9),
    publicBucketIssue: ID.issue(1),
    unencryptedIssue: ID.issue(2),
    emailInLogsIssue: ID.issue(3),
    connection: ID.connection(1),
    // Who can reach the data: anyone, a role that writes, an account outside, an unused role, a service.
    publicIdentity: ID.identity(1),
    exporterIdentity: ID.identity(2),
    vendorIdentity: ID.identity(3),
    legacyIdentity: ID.identity(4),
    serviceIdentity: ID.identity(5),
    waitingProposal: ID.proposal(1),
    madeProposal: ID.proposal(2),
  },
  scenario: {
    language,
    role,
    response: isResponseOn ? "on" : "off",
    data: dataSet,
    fail: isFailing ? "reads" : "",
    ai: isAiOn ? "on" : "",
    groups: ["on", "before"].includes(params.get("groups"))
      ? params.get("groups")
      : "",
  },
  getItemRequests: [],
  listRequests: [],
  countRequests: [],
  apiRequests: [],
  // Each press of a group's fix (#10370), with what it asked.
  groupFixes: [],
  updates: [],
  creates: [],
  unhandled: [],
};
window.__dataSecurityFixture = fixture;

function serialize(value) {
  return JSON.parse(JSON.stringify(value === undefined ? null : value));
}

function make(modelType, record) {
  return Object.assign(new modelType(), record);
}

function tableName(modelType) {
  return new modelType().tableName;
}

/*
 * ---------------------------------------------------------------------------
 * People and the project
 * ---------------------------------------------------------------------------
 */
const people = {
  maya: make(User, {
    _id: ID.user(1),
    name: new Name("Maya Chen"),
    email: new Email("maya.chen@acme-commerce.example"),
  }),
  diego: make(User, {
    _id: ID.user(2),
    name: new Name("Diego Alvarez"),
    email: new Email("diego.alvarez@acme-commerce.example"),
  }),
};

const project = make(Project, {
  _id: PROJECT_ID,
  name: "Acme Commerce",
});

/*
 * ---------------------------------------------------------------------------
 * The data stores
 * ---------------------------------------------------------------------------
 */
const tables = new Map();

function table(modelType) {
  const name = tableName(modelType);
  if (!tables.has(name)) {
    tables.set(name, { modelType, records: [] });
  }
  return tables.get(name).records;
}

const projectId = new ObjectID(PROJECT_ID);

table(CloudConnection).push({
  _id: ID.connection(1),
  projectId,
  name: "Acme production (AWS)",
  provider: CloudProvider.AWS,
  isEnabled: true,
  config: {
    [DATA_SECURITY_FIELD_KEY]: "content",
    [DATA_SECURITY_RESPONSE_FIELD_KEY]: isResponseOn ? "block" : "off",
  },
});

const STORES = [
  {
    _id: ID.store(1),
    projectId,
    name: "customer-exports",
    description: "Nightly CSV exports of customer orders for the finance team.",
    kind: DataStoreKind.AwsS3Bucket,
    provider: "aws",
    family: "Object storage",
    discoveredFrom: "Cloud inventory",
    cloudConnectionId: new ObjectID(ID.connection(1)),
    providerResourceId: "arn:aws:s3:::customer-exports",
    cloudAccountNumber: "123456789012",
    region: "eu-west-1",
    environment: DataStoreEnvironment.Production,
    sensitivity: DataSensitivity.Restricted,
    dataTypeIds: ["email-address", "credit-card-number"],
    dataCategories: [DataCategory.ContactAndIdentity, DataCategory.Financial],
    exposure: DataStoreExposure.Public,
    posture: {
      readAt: ago(2 * HOUR).toISOString(),
      publicRead: true,
      publicReason: 'The bucket policy grants s3:GetObject to Principal "*".',
      blockPublicAccess: false,
      encryptedAtRest: true,
      customerManagedKey: false,
      encryptionInTransitEnforced: false,
      // Off, so its deleted files cannot be recovered: Turn On Versioning fixes it.
      versioning: false,
      accessLogging: false,
    },
    sizeInBytes: 48 * 1024 * 1024 * 1024,
    objectCount: 182340,
    estimatedRecords: 2400000,
    isPublicByDesign: false,
    isAiData: false,
    isContentScanEnabled: true,
    configurationReadAt: ago(2 * HOUR),
    contentScannedAt: ago(5 * HOUR),
    contentScanStatus: "Succeeded",
    findingCount: 2,
    // Its open issues: public-read, access-not-logged, deleted-data-not-recoverable.
    openIssueCount: 3,
    highestIssueSeverity: SecuritySeverity.Critical,
    riskScore: 92,
    isArchived: false,
    firstSeenAt: ago(21 * DAY),
    lastSeenAt: ago(15 * MINUTE),
  },
  {
    _id: ID.store(2),
    projectId,
    name: "orders-db",
    description: "The checkout service's PostgreSQL database.",
    kind: DataStoreKind.AwsRdsInstance,
    provider: "aws",
    family: "Database",
    discoveredFrom: "Cloud inventory",
    cloudConnectionId: new ObjectID(ID.connection(1)),
    providerResourceId: "arn:aws:rds:eu-west-1:123456789012:db:orders-db",
    cloudAccountNumber: "123456789012",
    region: "eu-west-1",
    environment: DataStoreEnvironment.Production,
    sensitivity: DataSensitivity.Confidential,
    dataTypeIds: ["email-address"],
    dataCategories: [DataCategory.ContactAndIdentity],
    exposure: DataStoreExposure.Private,
    posture: {
      readAt: ago(2 * HOUR).toISOString(),
      publicNetworkAccess: false,
      encryptedAtRest: false,
      backupsEnabled: true,
      backupRetentionDays: 7,
      deletionProtection: false,
    },
    estimatedRecords: 640000,
    isPublicByDesign: false,
    isAiData: false,
    isContentScanEnabled: true,
    configurationReadAt: ago(2 * HOUR),
    contentScanStatus: "Skipped",
    findingCount: 1,
    openIssueCount: 1,
    highestIssueSeverity: SecuritySeverity.High,
    riskScore: 61,
    isArchived: false,
    firstSeenAt: ago(21 * DAY),
    lastSeenAt: ago(15 * MINUTE),
  },
  {
    _id: ID.store(3),
    projectId,
    name: "analytics",
    description: "",
    kind: DataStoreKind.GcpBigQueryDataset,
    provider: "gcp",
    family: "Warehouse",
    discoveredFrom: "Cloud inventory",
    providerResourceId: "projects/acme-analytics/datasets/analytics",
    region: "europe-west1",
    environment: DataStoreEnvironment.Production,
    sensitivity: DataSensitivity.Internal,
    dataTypeIds: [],
    dataCategories: [],
    exposure: DataStoreExposure.Private,
    posture: { readAt: ago(3 * HOUR).toISOString(), encryptedAtRest: true },
    isPublicByDesign: false,
    isAiData: false,
    isContentScanEnabled: true,
    configurationReadAt: ago(3 * HOUR),
    contentScannedAt: ago(6 * HOUR),
    contentScanStatus: "Succeeded",
    findingCount: 0,
    openIssueCount: 0,
    riskScore: 0,
    isArchived: false,
    firstSeenAt: ago(14 * DAY),
    lastSeenAt: ago(15 * MINUTE),
  },
  {
    _id: ID.store(4),
    projectId,
    name: "checkout · Logs",
    description: "",
    kind: DataStoreKind.TelemetryLogs,
    serviceId: new ObjectID(ID.service(1)),
    storeKey: `telemetry:${ID.service(1)}:Logs`,
    provider: "oneuptime",
    family: "Telemetry",
    discoveredFrom: "Telemetry",
    region: "",
    environment: DataStoreEnvironment.Production,
    sensitivity: DataSensitivity.Confidential,
    dataTypeIds: ["email-address", "ip-address", "phone-number"],
    dataCategories: [DataCategory.ContactAndIdentity],
    exposure: DataStoreExposure.Private,
    posture: {},
    isPublicByDesign: false,
    isAiData: false,
    isContentScanEnabled: true,
    contentScannedAt: ago(40 * MINUTE),
    contentScanStatus: "Succeeded",
    findingCount: 3,
    openIssueCount: 1,
    highestIssueSeverity: SecuritySeverity.Medium,
    riskScore: 38,
    isArchived: false,
    firstSeenAt: ago(9 * DAY),
    lastSeenAt: ago(40 * MINUTE),
  },
];
table(DataStore).push(...STORES);

function storeById(id) {
  return table(DataStore).find((store) => {
    return store._id === String(id);
  });
}

/*
 * ---------------------------------------------------------------------------
 * Issues
 * ---------------------------------------------------------------------------
 */
function issue(number, data) {
  const store = storeById(data.dataStoreId);
  // A check the catalog has, titled and grouped as the server writes it.
  const check = getDataSecurityCheck(data.checkId);
  if (!check) {
    throw new Error(
      `The fixture names a check the catalog has not: ${data.checkId}`,
    );
  }
  const risk = getRiskScore({
    severity: data.severity,
    exposure: store.exposure,
    estimatedRecords: store.estimatedRecords,
    isProduction: store.environment === DataStoreEnvironment.Production,
  });
  return {
    _id: ID.issue(number),
    projectId,
    issueKey: `${data.checkId}:${data.dataStoreId}`,
    checkGroup: check.group,
    title: check.title,
    status: DataSecurityIssueStatus.Open,
    riskScore: risk.score,
    riskFactors: risk.factors,
    reopenCount: 0,
    frameworks: [],
    ...data,
    dataStoreId: new ObjectID(data.dataStoreId),
  };
}

table(DataSecurityIssue).push(
  issue(1, {
    dataStoreId: ID.store(1),
    checkId: "public-read",
    evidence:
      'The bucket policy grants s3:GetObject to Principal "*", and it holds Restricted data.',
    severity: SecuritySeverity.Critical,
    dataTypeIds: ["credit-card-number", "email-address"],
    firstDetectedAt: ago(3 * DAY),
    lastDetectedAt: ago(2 * HOUR),
    // What the project's settings started for it: a case, an alert, an incident.
    securityCaseId: new ObjectID(ID.securityCase(1)),
    alertId: new ObjectID(ID.alert(1)),
    incidentId: new ObjectID(ID.incident(1)),
  }),
  issue(2, {
    dataStoreId: ID.store(2),
    checkId: "not-encrypted-at-rest",
    evidence: "StorageEncrypted is false on the RDS instance.",
    severity: SecuritySeverity.High,
    dataTypeIds: ["email-address"],
    firstDetectedAt: ago(10 * DAY),
    lastDetectedAt: ago(2 * HOUR),
  }),
  issue(3, {
    dataStoreId: ID.store(4),
    checkId: "sensitive-data-in-telemetry",
    evidence:
      "2 kinds of sensitive data are not scrubbed: Email address, IP address.",
    severity: SecuritySeverity.Medium,
    dataTypeIds: ["email-address", "ip-address", "phone-number"],
    firstDetectedAt: ago(2 * DAY),
    lastDetectedAt: ago(40 * MINUTE),
  }),
  issue(4, {
    dataStoreId: ID.store(1),
    checkId: "access-not-logged",
    evidence: "Server access logging is off.",
    severity: SecuritySeverity.Medium,
    dataTypeIds: [],
    firstDetectedAt: ago(3 * DAY),
    lastDetectedAt: ago(2 * HOUR),
  }),
  issue(5, {
    dataStoreId: ID.store(1),
    checkId: "encryption-in-transit-not-enforced",
    evidence: "The bucket policy does not deny aws:SecureTransport false.",
    severity: SecuritySeverity.Low,
    dataTypeIds: [],
    status: DataSecurityIssueStatus.Accepted,
    acceptedReason: "Only served through CloudFront, which enforces HTTPS.",
    acceptedUntil: new Date(NOW.getTime() + 60 * DAY),
    acceptedByUserId: new ObjectID(ID.user(2)),
    firstDetectedAt: ago(3 * DAY),
    lastDetectedAt: ago(2 * HOUR),
  }),
  // A hardening fix, not an exposure: Turn On Versioning on the same bucket.
  issue(6, {
    dataStoreId: ID.store(1),
    checkId: "deleted-data-not-recoverable",
    evidence: "Versioning and soft delete are off.",
    severity: SecuritySeverity.Medium,
    dataTypeIds: ["credit-card-number", "email-address"],
    firstDetectedAt: ago(3 * DAY),
    lastDetectedAt: ago(2 * HOUR),
  }),
);

/*
 * ---------------------------------------------------------------------------
 * Findings, access, scans and flows
 * ---------------------------------------------------------------------------
 */
table(DataStoreFinding).push(
  {
    _id: ID.finding(1),
    projectId,
    dataStoreId: new ObjectID(ID.store(1)),
    findingKey: "credit-card-number:exports/orders-2026-10-26.csv:card_number",
    dataTypeId: "credit-card-number",
    dataTypeName: "Card number",
    dataCategory: DataCategory.Financial,
    sensitivity: DataSensitivity.Restricted,
    location: "exports/orders-2026-10-26.csv · card_number",
    locationKind: "Column",
    confidence: "High",
    matchCount: 412,
    valueCount: 500,
    matchPercent: 82,
    distinctValues: 409,
    testValueCount: 0,
    maskedSamples: [
      "4111 **** **** 1111",
      "5500 **** **** 0004",
      "3400 ****** *0009",
    ],
    isFreeText: false,
    isNameHinted: true,
    isFoundByName: false,
    isScrubbed: false,
    isSuppressed: false,
    firstSeenAt: ago(3 * DAY),
    lastSeenAt: ago(5 * HOUR),
  },
  {
    _id: ID.finding(2),
    projectId,
    dataStoreId: new ObjectID(ID.store(1)),
    findingKey: "email-address:exports/orders-2026-10-26.csv:email",
    dataTypeId: "email-address",
    dataTypeName: "Email address",
    dataCategory: DataCategory.ContactAndIdentity,
    sensitivity: DataSensitivity.Confidential,
    location: "exports/orders-2026-10-26.csv · email",
    locationKind: "Column",
    confidence: "High",
    matchCount: 498,
    valueCount: 500,
    matchPercent: 99,
    distinctValues: 471,
    testValueCount: 0,
    maskedSamples: ["j***@e******.com", "m***@a*******.example"],
    isFreeText: false,
    isNameHinted: true,
    isFoundByName: false,
    isScrubbed: false,
    isSuppressed: false,
    firstSeenAt: ago(3 * DAY),
    lastSeenAt: ago(5 * HOUR),
  },
  // Email addresses written into the checkout service's log lines (#9549).
  {
    _id: ID.finding(3),
    projectId,
    dataStoreId: new ObjectID(ID.store(4)),
    findingKey: "email-address:body",
    dataTypeId: "email-address",
    dataTypeName: "Email address",
    dataCategory: DataCategory.ContactAndIdentity,
    sensitivity: DataSensitivity.Confidential,
    location: "body",
    locationKind: "Body",
    confidence: "Medium",
    matchCount: 18,
    valueCount: 384,
    matchPercent: 5,
    distinctValues: 9,
    testValueCount: 0,
    maskedSamples: ["k***@a*************.example", "j***@a********.com"],
    isFreeText: true,
    isNameHinted: false,
    isFoundByName: false,
    isScrubbed: false,
    isSuppressed: false,
    firstSeenAt: ago(2 * DAY),
    lastSeenAt: ago(40 * MINUTE),
  },
  /*
   * OneUptime AI's suggestions for two columns of the exports no detector
   * placed, from their names and the shapes of their values: one nobody
   * judged yet, and one a person confirmed - High since.
   */
  {
    _id: ID.finding(4),
    projectId,
    dataStoreId: new ObjectID(ID.store(1)),
    findingKey: "date-of-birth:exports/orders-2026-10-26.csv:geb_datum",
    dataTypeId: "date-of-birth",
    dataTypeName: "Date of birth",
    dataCategory: DataCategory.ContactAndIdentity,
    sensitivity: DataSensitivity.Confidential,
    location: "exports/orders-2026-10-26.csv · geb_datum",
    locationKind: "Column",
    confidence: "Low",
    matchCount: 0,
    valueCount: 500,
    matchPercent: 0,
    distinctValues: 0,
    testValueCount: 0,
    maskedSamples: [],
    isFreeText: false,
    isNameHinted: false,
    isFoundByName: false,
    isScrubbed: false,
    isSuppressed: false,
    isAiSuggested: true,
    aiReason:
      "Geb. Datum is German for date of birth, and every value has the shape of a date.",
    isConfirmed: false,
    firstSeenAt: ago(1 * DAY),
    lastSeenAt: ago(5 * HOUR),
  },
  {
    _id: ID.finding(5),
    projectId,
    dataStoreId: new ObjectID(ID.store(1)),
    findingKey: "de-tax-id:exports/orders-2026-10-26.csv:steuer_nr",
    dataTypeId: "de-tax-id",
    dataTypeName: "Germany tax ID",
    dataCategory: DataCategory.GovernmentId,
    sensitivity: DataSensitivity.Restricted,
    location: "exports/orders-2026-10-26.csv · steuer_nr",
    locationKind: "Column",
    confidence: "High",
    matchCount: 0,
    valueCount: 500,
    matchPercent: 0,
    distinctValues: 0,
    testValueCount: 0,
    maskedSamples: [],
    isFreeText: false,
    isNameHinted: false,
    isFoundByName: false,
    isScrubbed: false,
    isSuppressed: false,
    isAiSuggested: true,
    aiReason:
      "Steuer-Nr is German for tax number, and the values are eleven digits.",
    isConfirmed: true,
    firstSeenAt: ago(6 * DAY),
    lastSeenAt: ago(5 * HOUR),
  },
  /*
   * Two more in the checkout service's logs: client IP addresses on every
   * request line, and phone numbers a scrub rule already masks at ingest.
   */
  {
    _id: ID.finding(8),
    projectId,
    dataStoreId: new ObjectID(ID.store(4)),
    findingKey: "ip-address:attributes.http.client_ip",
    dataTypeId: "ip-address",
    dataTypeName: "IP address",
    dataCategory: DataCategory.ContactAndIdentity,
    sensitivity: DataSensitivity.Confidential,
    location: "attributes.http.client_ip",
    locationKind: "Attribute",
    confidence: "High",
    matchCount: 50,
    valueCount: 50,
    matchPercent: 100,
    distinctValues: 31,
    testValueCount: 0,
    maskedSamples: ["81.***.***.***", "2a01:***:***:***"],
    isFreeText: false,
    isNameHinted: true,
    isFoundByName: false,
    isScrubbed: false,
    isSuppressed: false,
    firstSeenAt: ago(2 * DAY),
    lastSeenAt: ago(40 * MINUTE),
  },
  {
    _id: ID.finding(9),
    projectId,
    dataStoreId: new ObjectID(ID.store(4)),
    findingKey: "phone-number:attributes.user.phone",
    dataTypeId: "phone-number",
    dataTypeName: "Phone number",
    dataCategory: DataCategory.ContactAndIdentity,
    sensitivity: DataSensitivity.Confidential,
    location: "attributes.user.phone",
    locationKind: "Attribute",
    confidence: "High",
    matchCount: 9,
    valueCount: 12,
    matchPercent: 75,
    distinctValues: 9,
    testValueCount: 0,
    maskedSamples: ["+44 **** ***901"],
    isFreeText: false,
    isNameHinted: true,
    isFoundByName: false,
    isScrubbed: true,
    isSuppressed: false,
    firstSeenAt: ago(5 * DAY),
    lastSeenAt: ago(2 * DAY),
  },
);

/*
 * OneUptime AI's verdicts on the orders database's findings that wait for
 * a person (#10372): card numbers in an order number column, which the team
 * marked not sensitive on four stores; email addresses in a column the team
 * confirmed elsewhere; and an id column holding numbers that pass the Luhn
 * check, with nothing to go on. Two of the stores cited are ones the reader
 * may not read.
 */
const VERDICT_WRITTEN_AT = ago(2 * HOUR).toISOString();
const UNREADABLE_STORE = (n) => {
  return uuid("2f000000", n);
};

function verdictFinding(number, data) {
  return {
    _id: ID.finding(number),
    projectId,
    dataStoreId: new ObjectID(ID.store(2)),
    locationKind: "Column",
    valueCount: 500,
    testValueCount: 0,
    maskedSamples: [],
    isFreeText: false,
    isNameHinted: false,
    isFoundByName: false,
    isScrubbed: false,
    isSuppressed: false,
    isConfirmed: false,
    isAiSuggested: false,
    isConfirmedByAi: false,
    aiVerdictAt: ago(2 * HOUR),
    firstSeenAt: ago(1 * DAY),
    lastSeenAt: ago(2 * HOUR),
    ...data,
    findingKey: `${data.dataTypeId}:${data.location}`,
    aiVerdict: data.aiVerdictAnalysis.verdict,
  };
}

table(DataStoreFinding).push(
  verdictFinding(20, {
    dataTypeId: "credit-card-number",
    dataTypeName: "Card number",
    dataCategory: DataCategory.Financial,
    sensitivity: DataSensitivity.Restricted,
    location: "public.orders.order_number",
    confidence: "Low",
    matchCount: 61,
    matchPercent: 12,
    distinctValues: 61,
    maskedSamples: ["4532 **** **** 0366"],
    aiVerdictAnalysis: {
      version: 1,
      verdict: "NotSensitive",
      reason:
        "These are shop order numbers that pass the Luhn check by chance, like the order_number columns your team marked on other stores.",
      draft:
        "Shop order numbers that pass the Luhn check by chance, as on our other stores.",
      precedent: [
        {
          findingId: ID.finding(90),
          dataStoreId: ID.store(3),
          location: "shop.orders.order_number",
          decision: "NotSensitive",
          reason: "Shopify order numbers. They pass Luhn by chance.",
          isSameName: true,
          decidedAt: ago(9 * DAY).toISOString(),
        },
        {
          findingId: ID.finding(91),
          dataStoreId: ID.store(1),
          location: "exports/orders-2026-10-12.csv › order_number",
          decision: "NotSensitive",
          reason: "Order numbers in the nightly export, not cards.",
          isSameName: true,
          decidedAt: ago(12 * DAY).toISOString(),
        },
        {
          findingId: ID.finding(92),
          dataStoreId: UNREADABLE_STORE(1),
          location: "public.orders.order_number",
          decision: "NotSensitive",
          reason: "The same order numbers, in the read replica.",
          isSameName: true,
          decidedAt: ago(20 * DAY).toISOString(),
        },
        {
          findingId: ID.finding(93),
          dataStoreId: UNREADABLE_STORE(2),
          location: "billing.invoices.orderNumber",
          decision: "NotSensitive",
          reason: "Order numbers copied onto invoices.",
          isSameName: true,
          decidedAt: ago(31 * DAY).toISOString(),
        },
      ],
      signs: ["IdFieldWithLuhnNumbers"],
      language: "en",
      writtenAt: VERDICT_WRITTEN_AT,
    },
  }),
  verdictFinding(21, {
    dataTypeId: "email-address",
    dataTypeName: "Email address",
    dataCategory: DataCategory.ContactAndIdentity,
    sensitivity: DataSensitivity.Confidential,
    location: "public.newsletter_signups.contact",
    confidence: "Low",
    matchCount: 212,
    matchPercent: 42,
    distinctValues: 208,
    aiVerdictAnalysis: {
      version: 1,
      verdict: "Confirm",
      reason:
        "Newsletter sign-ups are people who gave their email address, as in the contact column your team confirmed on analytics.",
      draft: "",
      precedent: [
        {
          findingId: ID.finding(94),
          dataStoreId: ID.store(3),
          location: "marketing.leads.contact",
          decision: "Confirmed",
          reason: "",
          isSameName: true,
          decidedAt: ago(6 * DAY).toISOString(),
        },
      ],
      signs: [],
      language: "en",
      writtenAt: VERDICT_WRITTEN_AT,
    },
  }),
  verdictFinding(22, {
    dataTypeId: "us-npi",
    dataTypeName: "US National Provider Identifier",
    dataCategory: DataCategory.Health,
    sensitivity: DataSensitivity.Confidential,
    location: "public.orders.ref_no",
    confidence: "Medium",
    matchCount: 140,
    matchPercent: 28,
    distinctValues: 140,
    aiVerdictAnalysis: {
      version: 1,
      verdict: "CannotTell",
      reason:
        "Nobody on your team decided a finding like it, and an order's reference number says nothing of a healthcare provider. Look at a few values before you decide.",
      draft: "",
      precedent: [],
      signs: ["IdFieldWithLuhnNumbers"],
      language: "en",
      writtenAt: VERDICT_WRITTEN_AT,
    },
  }),
);

/*
 * The findings like the order numbers' that nobody decided yet: one more
 * on the orders database, and nine on other stores - what Apply to Similar
 * Findings lists after a person decides it (#10372).
 */
const SIMILAR_STORES = [
  "orders-replica",
  "orders-eu",
  "orders-us",
  "shop-archive",
  "billing",
  "returns",
  "support-desk",
  "warehouse-sync",
  "exports-2025",
];

function similarFindings(findingId) {
  const finding = table(DataStoreFinding).find((row) => {
    return row._id === findingId;
  });
  const decision = finding?.isSuppressed
    ? "NotSensitive"
    : finding?.isConfirmed
      ? "Confirmed"
      : "";
  if (!finding || finding._id !== ID.finding(20) || !decision) {
    return {
      findingId,
      decision,
      reason: "",
      hasName: true,
      findings: [],
    };
  }
  return {
    findingId,
    decision,
    reason: decision === "NotSensitive" ? finding.suppressedReason || "" : "",
    hasName: true,
    findings: [
      {
        findingId: uuid("4f000000", 1),
        dataStoreId: ID.store(2),
        storeName: "orders-db",
        storeKind: DataStoreKind.AwsRdsInstance,
        location: "public.refunds.order_number",
        locationKind: "Column",
        dataTypeId: "credit-card-number",
        dataTypeName: "Card number",
        confidence: "Low",
        aiVerdict: "NotSensitive",
        isSameStore: true,
      },
      ...SIMILAR_STORES.map((name, index) => {
        return {
          findingId: uuid("4f000000", index + 2),
          dataStoreId: uuid("2e000000", index + 1),
          storeName: name,
          storeKind: DataStoreKind.AwsRdsInstance,
          location:
            index === 7
              ? "sync.orders.orderNumber"
              : "public.orders.order_number",
          locationKind: "Column",
          dataTypeId: "credit-card-number",
          dataTypeName: "Card number",
          confidence: index % 3 === 0 ? "Medium" : "Low",
          aiVerdict: index % 2 === 0 ? "NotSensitive" : "",
          isSameStore: false,
        };
      }),
    ],
  };
}

table(DataStoreAccess).push(
  {
    _id: ID.access(1),
    projectId,
    dataStoreId: new ObjectID(ID.store(1)),
    accessKey: "public:read",
    principal: "*",
    principalName: "Everyone",
    principalType: DataStorePrincipalType.Public,
    accessLevel: DataStoreAccessLevel.Read,
    grantedVia: "Bucket policy",
    isExternal: true,
    isPublic: true,
    isSeenInTraces: false,
    firstSeenAt: ago(3 * DAY),
    lastSeenAt: ago(2 * HOUR),
  },
  {
    _id: ID.access(2),
    projectId,
    dataStoreId: new ObjectID(ID.store(1)),
    accessKey: "role:finance-exporter:write",
    principal: "arn:aws:iam::123456789012:role/finance-exporter",
    principalName: "finance-exporter",
    principalType: DataStorePrincipalType.Role,
    accessLevel: DataStoreAccessLevel.Write,
    grantedVia: "Bucket policy",
    isExternal: false,
    isPublic: false,
    isSeenInTraces: false,
    lastUsedAt: ago(9 * HOUR),
    firstSeenAt: ago(21 * DAY),
    lastSeenAt: ago(2 * HOUR),
  },
);

/*
 * Who reaches the stores through IAM, an account outside that may assume a
 * role, a role nobody has used in months and a service seen in traces -
 * each grant behind one of the identities below.
 */
table(DataStoreAccess).push(
  {
    _id: ID.access(3),
    projectId,
    dataStoreId: new ObjectID(ID.store(1)),
    accessKey: "account:210987654321:read",
    principal: "arn:aws:iam::210987654321:root",
    principalName: "210987654321",
    principalType: DataStorePrincipalType.Account,
    accessLevel: DataStoreAccessLevel.Read,
    grantedVia:
      "Can assume role vendor-reader: IAM policy AmazonS3ReadOnlyAccess",
    isExternal: true,
    isPublic: false,
    isSeenInTraces: false,
    isUnused: false,
    firstSeenAt: ago(9 * DAY),
    lastSeenAt: ago(2 * HOUR),
  },
  {
    _id: ID.access(4),
    projectId,
    dataStoreId: new ObjectID(ID.store(2)),
    accessKey: "role:legacy-etl:read",
    principal: "arn:aws:iam::123456789012:role/legacy-etl",
    principalName: "legacy-etl",
    principalType: DataStorePrincipalType.Role,
    accessLevel: DataStoreAccessLevel.Read,
    grantedVia: "Inline IAM policy orders-read",
    isExternal: false,
    isPublic: false,
    isSeenInTraces: false,
    isUnused: true,
    lastUsedAt: ago(140 * DAY),
    firstSeenAt: ago(300 * DAY),
    lastSeenAt: ago(2 * HOUR),
  },
  {
    _id: ID.access(5),
    projectId,
    dataStoreId: new ObjectID(ID.store(2)),
    accessKey: "service:checkout:read",
    principal: "66666666-6666-4666-8666-666666666666",
    principalName: "checkout",
    principalType: DataStorePrincipalType.Service,
    accessLevel: DataStoreAccessLevel.Read,
    grantedVia: "Seen in traces",
    isExternal: false,
    isPublic: false,
    isSeenInTraces: true,
    isUnused: false,
    lastUsedAt: ago(20 * MINUTE),
    firstSeenAt: ago(12 * DAY),
    lastSeenAt: ago(20 * MINUTE),
  },
  {
    _id: ID.access(6),
    projectId,
    dataStoreId: new ObjectID(ID.store(2)),
    accessKey: "role:finance-exporter:read",
    principal: "arn:aws:iam::123456789012:role/finance-exporter",
    principalName: "finance-exporter",
    principalType: DataStorePrincipalType.Role,
    accessLevel: DataStoreAccessLevel.Read,
    grantedVia: "IAM policy AmazonRDSReadOnlyAccess",
    isExternal: false,
    isPublic: false,
    isSeenInTraces: false,
    isUnused: false,
    lastUsedAt: ago(9 * HOUR),
    firstSeenAt: ago(21 * DAY),
    lastSeenAt: ago(2 * HOUR),
  },
);

/*
 * The identities those grants add up to, as the evaluator writes them:
 * the riskiest first on the Access page.
 */
table(DataSecurityIdentity).push(
  {
    _id: ID.identity(1),
    projectId,
    identityKey: "*",
    principal: "*",
    principalName: "Everyone",
    principalType: DataStorePrincipalType.Public,
    provider: "aws",
    isExternal: true,
    isPublic: true,
    isUnused: false,
    isSeenInTraces: false,
    storeCount: 1,
    sensitiveStoreCount: 1,
    restrictedStoreCount: 1,
    highestSensitivity: DataSensitivity.Restricted,
    highestAccessLevel: DataStoreAccessLevel.Read,
    canChangeSensitiveData: false,
    dataTypeIds: ["credit-card-number", "email-address"],
    estimatedRecords: 2400000,
    riskScore: 71,
    firstSeenAt: ago(3 * DAY),
    lastSeenAt: ago(2 * HOUR),
  },
  {
    _id: ID.identity(2),
    projectId,
    identityKey: "arn:aws:iam::123456789012:role/finance-exporter",
    principal: "arn:aws:iam::123456789012:role/finance-exporter",
    principalName: "finance-exporter",
    principalType: DataStorePrincipalType.Role,
    provider: "aws",
    isExternal: false,
    isPublic: false,
    isUnused: false,
    isSeenInTraces: false,
    storeCount: 2,
    sensitiveStoreCount: 2,
    restrictedStoreCount: 1,
    highestSensitivity: DataSensitivity.Restricted,
    highestAccessLevel: DataStoreAccessLevel.Write,
    canChangeSensitiveData: true,
    dataTypeIds: ["credit-card-number", "email-address", "phone-number"],
    estimatedRecords: 3040000,
    riskScore: 67,
    lastUsedAt: ago(9 * HOUR),
    firstSeenAt: ago(21 * DAY),
    lastSeenAt: ago(2 * HOUR),
  },
  {
    _id: ID.identity(3),
    projectId,
    identityKey: "arn:aws:iam::210987654321:root",
    principal: "arn:aws:iam::210987654321:root",
    principalName: "210987654321",
    principalType: DataStorePrincipalType.Account,
    provider: "aws",
    isExternal: true,
    isPublic: false,
    isUnused: false,
    isSeenInTraces: false,
    storeCount: 1,
    sensitiveStoreCount: 1,
    restrictedStoreCount: 1,
    highestSensitivity: DataSensitivity.Restricted,
    highestAccessLevel: DataStoreAccessLevel.Read,
    canChangeSensitiveData: false,
    dataTypeIds: ["credit-card-number", "email-address"],
    estimatedRecords: 2400000,
    riskScore: 66,
    firstSeenAt: ago(9 * DAY),
    lastSeenAt: ago(2 * HOUR),
  },
  {
    _id: ID.identity(4),
    projectId,
    identityKey: "arn:aws:iam::123456789012:role/legacy-etl",
    principal: "arn:aws:iam::123456789012:role/legacy-etl",
    principalName: "legacy-etl",
    principalType: DataStorePrincipalType.Role,
    provider: "aws",
    isExternal: false,
    isPublic: false,
    isUnused: true,
    isSeenInTraces: false,
    storeCount: 1,
    sensitiveStoreCount: 1,
    restrictedStoreCount: 0,
    highestSensitivity: DataSensitivity.Confidential,
    highestAccessLevel: DataStoreAccessLevel.Read,
    canChangeSensitiveData: false,
    dataTypeIds: ["email-address", "phone-number"],
    estimatedRecords: 640000,
    riskScore: 41,
    lastUsedAt: ago(140 * DAY),
    firstSeenAt: ago(300 * DAY),
    lastSeenAt: ago(2 * HOUR),
  },
  {
    _id: ID.identity(5),
    projectId,
    identityKey: "66666666-6666-4666-8666-666666666666",
    principal: "66666666-6666-4666-8666-666666666666",
    principalName: "checkout",
    principalType: DataStorePrincipalType.Service,
    provider: "oneuptime",
    isExternal: false,
    isPublic: false,
    isUnused: false,
    isSeenInTraces: true,
    storeCount: 1,
    sensitiveStoreCount: 1,
    restrictedStoreCount: 0,
    highestSensitivity: DataSensitivity.Confidential,
    highestAccessLevel: DataStoreAccessLevel.Read,
    canChangeSensitiveData: false,
    dataTypeIds: ["email-address", "phone-number"],
    estimatedRecords: 640000,
    riskScore: 31,
    lastUsedAt: ago(20 * MINUTE),
    firstSeenAt: ago(12 * DAY),
    lastSeenAt: ago(20 * MINUTE),
  },
);

table(DataSecurityScan).push(
  {
    _id: ID.scan(1),
    projectId,
    dataStoreId: new ObjectID(ID.store(1)),
    kind: "Content",
    status: "Succeeded",
    startedAt: ago(5 * HOUR + 3 * MINUTE),
    finishedAt: ago(5 * HOUR),
    durationInMs: 3 * MINUTE,
    objectsRead: 24,
    bytesRead: 6 * 1024 * 1024,
    findingsFound: 2,
    // What it read, by name, and what it could not: folded under its row.
    readLog: [
      "exports/orders-2026-10-26.csv",
      "exports/orders-2026-10-25.csv",
      "exports/refunds-2026-10.csv",
    ],
    warnings: [
      "exports/archive-2025.zip is larger than the 50 MB a sample reads, so it was skipped.",
    ],
  },
  {
    _id: ID.scan(2),
    projectId,
    dataStoreId: new ObjectID(ID.store(1)),
    cloudConnectionId: new ObjectID(ID.connection(1)),
    kind: "Configuration",
    status: "Succeeded",
    startedAt: ago(2 * HOUR + MINUTE),
    finishedAt: ago(2 * HOUR),
    durationInMs: MINUTE,
    storesRead: 2,
    findingsFound: 0,
  },
);

table(DataSecurityFlow).push({
  _id: ID.flow(1),
  projectId,
  flowKey: `copy:${ID.store(2)}:${ID.store(1)}`,
  kind: "Copy",
  sourceDataStoreId: new ObjectID(ID.store(2)),
  destinationDataStoreId: new ObjectID(ID.store(1)),
  destination: "customer-exports",
  dataTypeIds: ["email-address"],
  sensitivity: DataSensitivity.Confidential,
  isConfirmed: true,
  overlapPercent: 64,
  firstSeenAt: ago(9 * DAY),
  lastSeenAt: ago(5 * HOUR),
});

table(DataStoreOwnerUser).push({
  _id: ID.owner(1),
  projectId,
  dataStoreId: new ObjectID(ID.store(1)),
  userId: new ObjectID(ID.user(2)),
  user: people.diego,
});
table(DataStoreOwnerTeam);
table(DataStoreOwnerRule).push({
  _id: uuid("c1000000", 1),
  projectId,
  name: "Payments team owns payment stores",
  description: "Every store tagged team=payments goes to the payments team.",
  cloudTagPattern: "^team=payments$",
  isEnabled: true,
  notifyOwners: true,
});
table(DataStoreLabelRule);
// The project's members: an owner shown as a member, never as someone who left.
table(TeamMember).push(
  ...Object.values(people).map((person, index) => {
    return {
      _id: uuid("c2000000", index + 1),
      projectId,
      userId: new ObjectID(person._id),
      user: person,
      hasAcceptedInvitation: true,
    };
  }),
);
table(DataSecurityCheckSetting);
// Add Data Store's Scan From Probe picker: the project has no probe of its own.
table(Probe);
table(DataSecurityCustomDataType);
table(DataSecurityResidencyRule);
table(CodeRepository);
/*
 * The pull requests people link to an issue as their own fix (#10831),
 * listed on its How to Fix card: nobody linked one yet.
 */
table(DataSecurityIssuePullRequest);
// The label filters of the store lists: the project has no labels.
table(Label);

// What Settings > Scan Settings offers under Raise alerts and Declare incidents.
table(AlertSeverity).push(
  {
    _id: uuid("e1000000", 1),
    projectId,
    name: "Critical",
    order: 1,
    isArchived: false,
  },
  {
    _id: uuid("e1000000", 2),
    projectId,
    name: "Major",
    order: 2,
    isArchived: false,
  },
);
table(IncidentSeverity).push(
  {
    _id: uuid("f1000000", 1),
    projectId,
    name: "SEV1",
    order: 1,
    isArchived: false,
  },
  {
    _id: uuid("f1000000", 2),
    projectId,
    name: "SEV2",
    order: 2,
    isArchived: false,
  },
);

table(DataSecuritySetting).push({
  _id: ID.setting(1),
  projectId,
  isConfigurationScanEnabled: true,
  isContentScanEnabled: true,
  isTelemetryScanEnabled: true,
  keepMaskedSamples: true,
  openCasesForCriticalIssues: true,
  raiseAlertsForCriticalIssues: true,
  declareIncidentsForCriticalIssues: true,
  notifyOwners: true,
  contentScanIntervalInHours: 24,
});

/*
 * ---------------------------------------------------------------------------
 * Timelines
 * ---------------------------------------------------------------------------
 */
const STORE_LINK = `[Data Store customer-exports](https://oneuptime.acme-commerce.example/dashboard/${PROJECT_ID}/data-security/stores/${ID.store(1)})`;

table(DataStoreFeed).push(
  {
    _id: ID.feed(1),
    projectId,
    dataStoreId: new ObjectID(ID.store(1)),
    dataStoreFeedEventType: DataStoreFeedEventType.DataStoreCreated,
    displayColor: Blue500,
    feedInfoInMarkdown: `${STORE_LINK} was discovered by Data Security.`,
    postedAt: ago(21 * DAY),
  },
  {
    _id: ID.feed(2),
    projectId,
    dataStoreId: new ObjectID(ID.store(1)),
    dataStoreFeedEventType: DataStoreFeedEventType.OwnerUserAdded,
    displayColor: Blue500,
    feedInfoInMarkdown: `**Diego Alvarez** was added as an owner of ${STORE_LINK}.`,
    postedAt: ago(20 * DAY),
    user: people.maya,
    userId: new ObjectID(ID.user(1)),
  },
  {
    _id: ID.feed(3),
    projectId,
    dataStoreId: new ObjectID(ID.store(1)),
    dataStoreFeedEventType: DataStoreFeedEventType.DataStoreUpdated,
    displayColor: Gray500,
    feedInfoInMarkdown: `📝 ${STORE_LINK} was updated by **Maya Chen**.`,
    moreInformationInMarkdown:
      "**Environment**: Production\n\n**Public By Design**: Off",
    postedAt: ago(4 * DAY),
    user: people.maya,
    userId: new ObjectID(ID.user(1)),
  },
);

table(DataSecurityIssueFeed).push(
  {
    _id: ID.feed(11),
    projectId,
    dataSecurityIssueId: new ObjectID(ID.issue(1)),
    dataSecurityIssueFeedEventType: DataSecurityIssueFeedEventType.IssueOpened,
    displayColor: Red500,
    feedInfoInMarkdown:
      "The check **public-read** failed on this store for the first time: anyone on the internet can read it.",
    postedAt: ago(3 * DAY),
  },
  {
    _id: ID.feed(12),
    projectId,
    dataSecurityIssueId: new ObjectID(ID.issue(1)),
    dataSecurityIssueFeedEventType:
      DataSecurityIssueFeedEventType.SecurityCaseOpened,
    displayColor: Yellow500,
    feedInfoInMarkdown: "A security case was opened for this issue.",
    postedAt: ago(3 * DAY - MINUTE),
  },
  {
    _id: ID.feed(13),
    projectId,
    dataSecurityIssueId: new ObjectID(ID.issue(1)),
    dataSecurityIssueFeedEventType:
      DataSecurityIssueFeedEventType.AiExplanation,
    displayColor: Purple500,
    feedInfoInMarkdown: "OneUptime AI explained this issue.",
    moreInformationInMarkdown:
      "Turn on all four **Block Public Access** settings of the bucket, then remove the policy statement that grants `s3:GetObject` to `*`.",
    postedAt: ago(2 * DAY),
    user: people.maya,
    userId: new ObjectID(ID.user(1)),
  },
);

/*
 * ---------------------------------------------------------------------------
 * OneUptime AI's work on the issues (#10364)
 * ---------------------------------------------------------------------------
 *
 * Data Security → AI lists what OneUptime AI proposes and made, and the
 * issues it left alone; the side menu counts what waits beside AI, on every
 * page. The project has the switch on, as a new project does. The default
 * data set has no proposal, so every other page reads as it did; ?ai=on
 * adds one waiting on the logs' email issue, one made without asking, and
 * one issue left alone.
 */
table(Project).push({
  _id: PROJECT_ID,
  name: "Acme Commerce",
  enableAi: true,
  enableAutomaticDataSecurityAi: true,
});
table(DataSecurityAiProposal);
table(DataSecurityAiDecision);
// Data Security's AI rules: AI rules with the DataSecurityIssue trigger.
table(AutoRemediationRule);

if (isAiOn) {
  table(AutoRemediationRule).push({
    _id: ID.rule(1),
    projectId,
    name: "Production stores",
    triggerEntityType: AutoRemediationTriggerEntity.DataSecurityIssue,
    isEnabled: true,
    dataSecurityAnalyze: DataSecurityAiAutonomy.WithoutAsking,
    dataSecurityContain: DataSecurityAiAutonomy.Suggest,
    dataSecurityFix: DataSecurityAiAutonomy.Suggest,
    dataSecurityJudge: DataSecurityAiAutonomy.Off,
    dataStoreEnvironments: ["Production"],
  });
  table(DataSecurityAiProposal).push(
    {
      _id: ID.proposal(1),
      projectId,
      dataSecurityIssueId: new ObjectID(ID.issue(3)),
      dataStoreId: new ObjectID(ID.store(4)),
      kind: DataSecurityAiProposalKind.ScrubTelemetry,
      work: DataSecurityAiWork.Contain,
      safety: DataSecurityAiChangeSafety.MaskOnly,
      status: DataSecurityAiProposalStatus.Proposed,
      riskScore: 72,
      title: "Scrub Email address in log.body of checkout · Logs",
      changeMarkdown:
        "A log scrub rule, **Data Security: Email address in `log.body`**, that masks email addresses in the service's new logs before they are stored.",
      reasonMarkdown:
        "**Email address in logs**: Email address was found in 1 place of checkout · Logs in the last 7 days, and no scrub rule hides it as the telemetry arrives.",
      proofMarkdown:
        "The issue's own check decides. Once the rule is made, the store is checked again: the issue resolves when none of its data is left unscrubbed.",
      undoMarkdown:
        "Undo deletes the scrub rule this made - never a rule that was there before - and checks the store again.",
      plan: {
        places: [
          {
            signal: "Logs",
            dataTypeId: "email",
            dataTypeName: "Email address",
            location: "log.body",
          },
        ],
      },
      askReason: DataSecurityAiAskReason.NotProvenSafe,
      autoRemediationRuleId: new ObjectID(ID.rule(1)),
      autoRemediationRuleName: "Production stores",
      createdAt: ago(2 * HOUR),
    },
    {
      _id: ID.proposal(2),
      projectId,
      dataSecurityIssueId: new ObjectID(ID.issue(3)),
      dataStoreId: new ObjectID(ID.store(4)),
      kind: DataSecurityAiProposalKind.ScrubTelemetry,
      work: DataSecurityAiWork.Contain,
      safety: DataSecurityAiChangeSafety.MaskOnly,
      status: DataSecurityAiProposalStatus.AppliedWithoutAsking,
      riskScore: 40,
      title: "Scrub Phone number in log.body of checkout · Logs",
      plan: { places: [] },
      createdAt: ago(DAY + HOUR),
      appliedAt: ago(DAY),
    },
  );
  table(DataSecurityAiDecision).push({
    _id: ID.decision(1),
    projectId,
    dataSecurityIssueId: new ObjectID(ID.issue(2)),
    dataStoreId: new ObjectID(ID.store(2)),
    didAct: false,
    skipReason: DataSecurityAiIssueSkipReason.NoRuleMatched,
    entries: [
      {
        work: DataSecurityAiWork.Analyze,
        reason: DataSecurityAiDecisionReason.WorkOff,
      },
    ],
    createdAt: ago(3 * HOUR),
  });
}

/*
 * ---------------------------------------------------------------------------
 * OneUptime AI's analysis of an issue (#10369)
 * ---------------------------------------------------------------------------
 *
 * What an issue keeps, as the server sends it to a reader who may read
 * every fact it rests on (DataSecurityIssueAnalysisReader): ?ai=on gives
 * the public bucket's issue one - Real, what it puts at risk, what blocking
 * public access would break and the shortest path, each line with the
 * facts it rests on - and every other issue none, as an issue nobody
 * analyzed yet. Reading it asks OneUptime AI nothing; Analyze Again with
 * nothing changed keeps it, as the server does.
 */
const ANALYSES = new Map();

if (isAiOn) {
  ANALYSES.set(ID.issue(1), {
    version: DATA_SECURITY_ANALYSIS_VERSION,
    verdict: DataSecurityAiVerdict.Real,
    language: "en",
    analyzedAt: ago(3 * DAY - 2 * MINUTE).toISOString(),
    lines: {
      reason: {
        text: "customer-exports holds card numbers and email addresses, and its bucket policy lets anyone on the internet read it. Nothing marks it public by design.",
        facts: ["S1", "S2", "R1"],
      },
      risk: {
        text: "About 2,400,000 records of card numbers and email addresses, which anyone who finds the bucket can download without signing in.",
        facts: ["S1", "R1"],
      },
      breaks: {
        text: "Blocking public access takes away Everyone's read through the bucket policy. finance-exporter keeps its write, so the nightly exports still land, and account 210987654321 keeps its read through vendor-reader.",
        facts: ["R1", "R2", "R3"],
      },
      path: {
        text: "Block Public Access on customer-exports from this page, then ask Diego Alvarez whether the account outside should still read it.",
        facts: ["A1", "O1"],
      },
    },
    hiddenLines: {},
    facts: [
      {
        id: "I1",
        kind: DataSecurityAnalysisFactKind.Issue,
        recordIds: [ID.issue(1)],
        checkId: "public-read",
        severity: SecuritySeverity.Critical,
      },
      {
        id: "S1",
        kind: DataSecurityAnalysisFactKind.StoreHolds,
        recordIds: [ID.store(1)],
        dataTypeIds: ["email-address", "credit-card-number"],
        dataTypeNames: ["Email address", "Card number"],
        sensitivity: DataSensitivity.Restricted,
        records: 2400000,
        objects: 180000,
      },
      {
        id: "S2",
        kind: DataSecurityAnalysisFactKind.StoreExposure,
        recordIds: [ID.store(1)],
        exposure: DataStoreExposure.Public,
        isPublicByDesign: false,
        publicReason: 'The bucket policy grants s3:GetObject to Principal "*".',
      },
      {
        id: "R0",
        kind: DataSecurityAnalysisFactKind.Reach,
        recordIds: [],
        identities: 3,
        publicGrants: 1,
        externalGrants: 1,
        writeGrants: 1,
        usedLately: 1,
      },
      {
        id: "R1",
        kind: DataSecurityAnalysisFactKind.Grant,
        recordIds: [ID.access(1)],
        principal: "Everyone",
        principalType: DataStorePrincipalType.Public,
        accessLevel: DataStoreAccessLevel.Read,
        grantedVia: "Bucket policy",
        isPublic: true,
        isExternal: true,
        lastUsed: DataSecurityRecency.Unknown,
        isRemovedByFix: true,
      },
      {
        id: "R2",
        kind: DataSecurityAnalysisFactKind.Grant,
        recordIds: [ID.access(3)],
        principal: "210987654321",
        principalType: DataStorePrincipalType.Account,
        accessLevel: DataStoreAccessLevel.Read,
        grantedVia:
          "Can assume role vendor-reader: IAM policy AmazonS3ReadOnlyAccess",
        isPublic: false,
        isExternal: true,
        lastUsed: DataSecurityRecency.Unknown,
        isRemovedByFix: false,
      },
      {
        id: "R3",
        kind: DataSecurityAnalysisFactKind.Grant,
        recordIds: [ID.access(2)],
        principal: "finance-exporter",
        principalType: DataStorePrincipalType.Role,
        accessLevel: DataStoreAccessLevel.Write,
        grantedVia: "Bucket policy",
        isPublic: false,
        isExternal: false,
        lastUsed: DataSecurityRecency.Day,
        isRemovedByFix: false,
      },
      {
        id: "K1",
        kind: DataSecurityAnalysisFactKind.SecurityCase,
        recordIds: [ID.securityCase(1)],
        securityCaseId: ID.securityCase(1),
      },
      {
        id: "A1",
        kind: DataSecurityAnalysisFactKind.Response,
        recordIds: [ID.store(1)],
        action: DataSecurityResponseAction.BlockPublicAccess,
        isAvailable: isResponseOn,
        unavailableReason: isResponseOn
          ? undefined
          : DataSecurityResponseUnavailableReason.ResponseOff,
      },
      {
        id: "O1",
        kind: DataSecurityAnalysisFactKind.Owners,
        recordIds: [ID.owner(1)],
        ownerNames: ["Diego Alvarez"],
        owners: 1,
      },
    ],
  });
}

// The analysis an issue keeps, or null: none, or no such issue.
function issueAnalysis(issueId) {
  const issue = table(DataSecurityIssue).find((row) => {
    return row._id === issueId;
  });
  return (issue && ANALYSES.get(issueId)) || null;
}

/*
 * ---------------------------------------------------------------------------
 * The other data sets: a busy project, and a new one
 * ---------------------------------------------------------------------------
 */

// ?data=busy: stores with long names, as real accounts name them.
const BUSY_IDENTITY_NAMES = [
  "AWSReservedSSO_DataEngineeringPowerUserAccess_7a1b2c3d4e5f6a7b",
  "eks-nodegroup-payments-production-eu-central-1-NodeInstanceRole-1X2Y3Z",
  "customer-data-platform-nightly-export-to-partner-warehouse",
  "terraform-ci-deployer",
  "analytics-reader",
  "support-tools-readonly-access-for-escalations",
  "backup-vault-restore-operator",
  "ml-feature-store-training-pipeline-role",
];

const BUSY_STORES = [
  [
    "prod-eu-west-1-customer-analytics-events-archive-2026",
    DataStoreKind.AwsS3Bucket,
    "aws",
    "eu-west-1",
  ],
  [
    "billing-invoices-pdf-exports-for-the-finance-team",
    DataStoreKind.AwsS3Bucket,
    "aws",
    "us-east-1",
  ],
  [
    "hr-employee-records-nightly-backups",
    DataStoreKind.AzureStorageAccount,
    "azure",
    "westeurope",
  ],
  [
    "payments-ledger-primary",
    DataStoreKind.AwsRdsInstance,
    "aws",
    "eu-central-1",
  ],
  [
    "payments-ledger-replica-for-reporting",
    DataStoreKind.AwsRdsInstance,
    "aws",
    "eu-central-1",
  ],
  [
    "support-ticket-attachments",
    DataStoreKind.GcpStorageBucket,
    "gcp",
    "europe-west4",
  ],
  [
    "marketing-campaign-audiences-lookalike-segments",
    DataStoreKind.GcpBigQueryDataset,
    "gcp",
    "us-central1",
  ],
  [
    "identity-service-users",
    DataStoreKind.AwsDynamoDbTable,
    "aws",
    "us-west-2",
  ],
  [
    "orders-db-snapshot-2026-10-01",
    DataStoreKind.AwsRdsSnapshot,
    "aws",
    "eu-west-1",
  ],
  ["data-lake-raw-clickstream", DataStoreKind.AwsS3Bucket, "aws", "eu-west-1"],
  ["claims-processing", DataStoreKind.AzureSqlDatabase, "azure", "northeurope"],
  [
    "patient-portal-uploads",
    DataStoreKind.AzureStorageAccount,
    "azure",
    "northeurope",
  ],
  [
    "analytics-staging",
    DataStoreKind.GcpBigQueryDataset,
    "gcp",
    "europe-west1",
  ],
  [
    "mobile-app-crash-reports",
    DataStoreKind.GcpStorageBucket,
    "gcp",
    "us-east1",
  ],
  ["kyc-document-scans", DataStoreKind.AwsS3Bucket, "aws", "ap-south-1"],
  [
    "loyalty-program-members",
    DataStoreKind.AzurePostgreSqlServer,
    "azure",
    "centralindia",
  ],
  [
    "legacy-crm-export-do-not-use",
    DataStoreKind.AwsS3Bucket,
    "aws",
    "us-east-1",
  ],
  [
    "search-index-source-documents",
    DataStoreKind.AwsS3Bucket,
    "aws",
    "eu-west-2",
  ],
  [
    "warehouse-finance-reporting",
    DataStoreKind.GcpBigQueryDataset,
    "gcp",
    "europe-west3",
  ],
  [
    "dev-copy-of-production-users",
    DataStoreKind.PostgreSql,
    "self-managed",
    "",
  ],
  ["vendor-shared-exports", DataStoreKind.AwsS3Bucket, "aws", "eu-west-1"],
  [
    "call-center-recordings-metadata",
    DataStoreKind.AwsDynamoDbTable,
    "aws",
    "eu-west-1",
  ],
  [
    "fraud-model-training-features",
    DataStoreKind.AwsS3Bucket,
    "aws",
    "us-east-2",
  ],
  ["gift-card-balances", DataStoreKind.AwsRdsInstance, "aws", "us-east-2"],
  ["tax-forms-archive", DataStoreKind.AzureStorageAccount, "azure", "eastus"],
  ["newsletter-subscribers", DataStoreKind.PostgreSql, "self-managed", ""],
];

const BUSY_CHECKS = [
  ["public-read", SecuritySeverity.Critical],
  ["not-encrypted-at-rest", SecuritySeverity.High],
  ["access-not-logged", SecuritySeverity.Medium],
  ["no-backups", SecuritySeverity.High],
  ["no-owner", SecuritySeverity.Medium],
  ["shared-with-external-accounts", SecuritySeverity.High],
  ["deletion-protection-off", SecuritySeverity.Low],
  ["secrets-stored", SecuritySeverity.Critical],
];

const SENSITIVITY_CYCLE = [
  DataSensitivity.Restricted,
  DataSensitivity.Confidential,
  DataSensitivity.Confidential,
  DataSensitivity.Internal,
];

const EXPOSURE_CYCLE = [
  DataStoreExposure.Public,
  DataStoreExposure.Private,
  DataStoreExposure.OtherAccounts,
  DataStoreExposure.Private,
  DataStoreExposure.InternetReachable,
];

function addBusyData() {
  /*
   * Identities with the long names a big account has: a role path and a
   * session-length name, an SSO permission set, a service account.
   */
  BUSY_IDENTITY_NAMES.forEach((name, index) => {
    const external = index % 4 === 1;
    const principal = `arn:aws:iam::${external ? "999988887777" : "123456789012"}:role/service-role/${name}`;
    table(DataSecurityIdentity).push({
      _id: ID.identity(20 + index),
      projectId,
      identityKey: principal,
      principal,
      principalName: name,
      principalType: DataStorePrincipalType.Role,
      provider: "aws",
      isExternal: external,
      isPublic: false,
      isUnused: index % 3 === 2,
      isSeenInTraces: false,
      storeCount: 3 + index,
      sensitiveStoreCount: 1 + (index % 3),
      restrictedStoreCount: index % 2,
      highestSensitivity:
        index % 2 === 1
          ? DataSensitivity.Restricted
          : DataSensitivity.Confidential,
      highestAccessLevel:
        index % 3 === 0
          ? DataStoreAccessLevel.Admin
          : DataStoreAccessLevel.Read,
      canChangeSensitiveData: index % 3 === 0,
      dataTypeIds: ["email-address", "credit-card-number"],
      estimatedRecords: (index + 1) * 90000,
      riskScore: 60 - index,
      lastUsedAt:
        index % 3 === 2 ? ago((100 + index) * DAY) : ago(index * HOUR),
      firstSeenAt: ago(40 * DAY),
      lastSeenAt: ago(2 * HOUR),
    });
  });

  BUSY_STORES.forEach(([name, kind, provider, region], index) => {
    const number = 10 + index;
    const sensitivity = SENSITIVITY_CYCLE[index % SENSITIVITY_CYCLE.length];
    table(DataStore).push({
      _id: ID.store(number),
      projectId,
      name,
      description: "",
      kind,
      provider,
      discoveredFrom:
        provider === "self-managed" ? "Manual" : "Cloud inventory",
      providerResourceId: `${provider}:${name}`,
      region,
      environment:
        name.startsWith("dev-") || name.includes("staging")
          ? DataStoreEnvironment.Development
          : DataStoreEnvironment.Production,
      sensitivity,
      dataTypeIds:
        sensitivity === DataSensitivity.Internal
          ? []
          : index % 3 === 0
            ? ["credit-card-number", "email-address"]
            : ["email-address"],
      dataCategories:
        sensitivity === DataSensitivity.Internal
          ? []
          : index % 3 === 0
            ? [DataCategory.ContactAndIdentity, DataCategory.Financial]
            : [DataCategory.ContactAndIdentity],
      exposure: EXPOSURE_CYCLE[index % EXPOSURE_CYCLE.length],
      posture: { readAt: ago(3 * HOUR).toISOString(), encryptedAtRest: true },
      estimatedRecords: (index + 1) * 120000,
      isPublicByDesign: false,
      isAiData: false,
      isContentScanEnabled: true,
      configurationReadAt: ago(3 * HOUR),
      contentScannedAt: index % 4 === 3 ? undefined : ago(7 * HOUR),
      contentScanStatus: index % 4 === 3 ? "Skipped" : "Succeeded",
      findingCount: index % 5,
      isArchived: false,
      firstSeenAt: ago((20 + index) * DAY),
      lastSeenAt: ago(20 * MINUTE),
    });

    // An open issue on every store, and a second on every third one.
    const checks =
      index % 3 === 0
        ? [
            BUSY_CHECKS[index % BUSY_CHECKS.length],
            BUSY_CHECKS[(index + 3) % BUSY_CHECKS.length],
          ]
        : [BUSY_CHECKS[index % BUSY_CHECKS.length]];

    checks.forEach(([checkId, severity], checkIndex) => {
      table(DataSecurityIssue).push(
        issue(100 + index * 2 + checkIndex, {
          dataStoreId: ID.store(number),
          checkId,
          evidence: `What the check saw on ${name}.`,
          severity,
          dataTypeIds: [],
          firstDetectedAt: ago((1 + (index % 9)) * DAY),
          lastDetectedAt: ago(3 * HOUR),
        }),
      );
    });
  });
}

// ?data=empty: a new project, with no cloud connection and nothing found.
function emptyData() {
  for (const modelType of [
    CloudConnection,
    DataStore,
    DataSecurityIssue,
    DataStoreFinding,
    DataStoreAccess,
    DataSecurityIdentity,
    DataSecurityScan,
    DataSecurityFlow,
    DataStoreOwnerUser,
    DataStoreOwnerRule,
    DataStoreFeed,
    DataSecurityIssueFeed,
    DataSecurityAiProposal,
    DataSecurityAiDecision,
    AutoRemediationRule,
  ]) {
    table(modelType).length = 0;
  }
}

/*
 * A busy project's logs also carry order numbers in an attribute, which the
 * card number detector found and OneUptime AI judged (#10372): what In Your
 * Telemetry draws across the finding's row.
 */
function addTelemetryVerdict() {
  table(DataStoreFinding).push({
    _id: ID.finding(23),
    projectId,
    dataStoreId: new ObjectID(ID.store(4)),
    findingKey: "credit-card-number:attributes.order.number",
    dataTypeId: "credit-card-number",
    dataTypeName: "Card number",
    dataCategory: DataCategory.Financial,
    sensitivity: DataSensitivity.Restricted,
    location: "attributes.order.number",
    locationKind: "Attribute",
    confidence: "Low",
    matchCount: 7,
    valueCount: 50,
    matchPercent: 14,
    distinctValues: 7,
    testValueCount: 0,
    maskedSamples: ["4532 **** **** 0366"],
    isFreeText: false,
    isNameHinted: false,
    isFoundByName: false,
    isScrubbed: false,
    isSuppressed: false,
    isConfirmed: false,
    isAiSuggested: false,
    isConfirmedByAi: false,
    aiVerdict: "NotSensitive",
    aiVerdictAt: ago(2 * HOUR),
    aiVerdictAnalysis: {
      version: 1,
      verdict: "NotSensitive",
      reason:
        "Order numbers the checkout service logs with each request; they pass the Luhn check by chance, like the order_number columns your team marked.",
      draft: "Order numbers in the request logs, not cards.",
      precedent: [
        {
          findingId: ID.finding(90),
          dataStoreId: ID.store(3),
          location: "shop.orders.order_number",
          decision: "NotSensitive",
          reason: "Shopify order numbers. They pass Luhn by chance.",
          isSameName: true,
          decidedAt: ago(9 * DAY).toISOString(),
        },
      ],
      signs: ["IdFieldWithLuhnNumbers"],
      language: "en",
      writtenAt: ago(2 * HOUR).toISOString(),
    },
    firstSeenAt: ago(1 * DAY),
    lastSeenAt: ago(40 * MINUTE),
  });
}

if (dataSet === "busy") {
  addBusyData();
  addTelemetryVerdict();
}

if (dataSet === "empty") {
  emptyData();
}

/*
 * ---------------------------------------------------------------------------
 * Issues with one cause (#10370): ?groups=on
 * ---------------------------------------------------------------------------
 *
 * Three groups of issues one mistake made, as the grouping keeps them:
 *
 *   - forty S3 buckets the static-site Terraform module made, access
 *     logging off on all of them (six fixed already): one pull request to
 *     the module, in acme/infra;
 *   - twelve public buckets the export-job role made in the console - the
 *     customer-exports bucket among them - one marked Public By Design and
 *     one whose analysis says the fix would break what reads it: one
 *     approval, through the cloud connection;
 *   - five DynamoDB tables of the billing-tables CloudFormation stack
 *     without point-in-time recovery, two fixed, its pull request open.
 *
 * With ?ai=on OneUptime AI named each from its facts.
 *
 * ?groups=before is the same stores and issues before any group was kept:
 * every issue a row of the list, as Issues was before #10370.
 */
const hasIssueGroupStores =
  ["on", "before"].includes(params.get("groups")) && dataSet !== "empty";
const hasIssueGroups = params.get("groups") === "on" && dataSet !== "empty";

// The group an issue is in: none before the grouping kept one.
function inGroup(groupId) {
  return hasIssueGroups
    ? { dataSecurityIssueGroupId: new ObjectID(groupId) }
    : {};
}

const GROUP = {
  module: uuid("1c000000", 1),
  exports: uuid("1c000000", 2),
  stack: uuid("1c000000", 3),
};
const INFRA_REPOSITORY_ID = uuid("1c100000", 1);
const BILLING_TASK_ID = uuid("1c200000", 1);
const MODULE_TASK_ID = uuid("1c200000", 2);

const STATIC_SITES = [
  "marketing",
  "docs",
  "blog",
  "careers",
  "status",
  "help-center",
  "partners",
  "investors",
  "press",
  "events",
  "academy",
  "community",
  "developers",
  "brand",
  "legal",
  "privacy",
  "security",
  "trust",
  "pricing",
  "store",
  "gift-cards",
  "rewards",
  "loyalty",
  "support",
  "learn",
  "webinars",
  "podcast",
  "newsroom",
  "jobs",
  "labs",
  "research",
  "design-system",
  "api-reference",
  "changelog",
  "roadmap",
  "forum",
  "knowledge-base",
  "promotions",
  "launch",
  "holiday",
];

// What each group's fix is, once a press asked for it.
const groupFixes = new Map();

function groupStore(number, data) {
  return {
    _id: ID.store(number),
    projectId,
    description: "",
    provider: "aws",
    discoveredFrom: "Cloud inventory",
    cloudAccountNumber: "123456789012",
    environment: DataStoreEnvironment.Production,
    dataTypeIds: [],
    dataCategories: [],
    posture: { readAt: ago(2 * HOUR).toISOString(), encryptedAtRest: true },
    estimatedRecords: 4000,
    isPublicByDesign: false,
    isAiData: false,
    isContentScanEnabled: true,
    configurationReadAt: ago(2 * HOUR),
    findingCount: 0,
    isArchived: false,
    firstSeenAt: ago(60 * DAY),
    lastSeenAt: ago(20 * MINUTE),
    ...data,
  };
}

function addIssueGroups() {
  // The static-site module's buckets.
  STATIC_SITES.forEach((site, index) => {
    const number = 300 + index;
    table(DataStore).push(
      groupStore(number, {
        name: `acme-${site}-site`,
        kind: DataStoreKind.AwsS3Bucket,
        family: "Object storage",
        providerResourceId: `arn:aws:s3:::acme-${site}-site`,
        region: index % 3 === 0 ? "us-east-1" : "eu-west-1",
        sensitivity: DataSensitivity.Internal,
        exposure: DataStoreExposure.Private,
        cloudTags: {
          module: "static-site",
          "managed-by": "terraform",
          team: "web",
        },
        posture: {
          readAt: ago(2 * HOUR).toISOString(),
          encryptedAtRest: true,
          accessLogging: index < 6,
        },
      }),
    );
    table(DataSecurityIssue).push(
      issue(500 + index, {
        dataStoreId: ID.store(number),
        checkId: "access-not-logged",
        evidence: `Server access logging is off on acme-${site}-site.`,
        severity:
          index % 4 === 0 ? SecuritySeverity.Medium : SecuritySeverity.Low,
        firstDetectedAt: ago((2 + (index % 5)) * DAY),
        lastDetectedAt: ago(2 * HOUR),
        ...inGroup(GROUP.module),
        // The first six were fixed by hand, before the group's pull request.
        ...(index < 6
          ? {
              status: DataSecurityIssueStatus.Resolved,
              resolvedAt: ago((1 + index) * DAY),
            }
          : {}),
      }),
    );
  });

  // The export-job role's buckets, made in the console - the customer-exports bucket among them.
  for (let index = 1; index <= 11; index++) {
    const number = 360 + index;
    const name = `acme-exports-${String(index).padStart(2, "0")}`;
    table(DataStore).push(
      groupStore(number, {
        name,
        kind: DataStoreKind.AwsS3Bucket,
        family: "Object storage",
        providerResourceId: `arn:aws:s3:::${name}`,
        region: "eu-west-1",
        cloudConnectionId: new ObjectID(ID.connection(1)),
        sensitivity: DataSensitivity.Confidential,
        exposure: DataStoreExposure.Public,
        dataTypeIds: ["email-address"],
        dataCategories: [DataCategory.ContactAndIdentity],
        estimatedRecords: 20000 * index,
        // The press kit is meant to be public.
        isPublicByDesign: index === 11,
      }),
    );
    table(DataSecurityIssue).push(
      issue(560 + index, {
        dataStoreId: ID.store(number),
        checkId: "public-read",
        evidence: `The bucket policy of ${name} grants s3:GetObject to Principal "*".`,
        severity: SecuritySeverity.Critical,
        dataTypeIds: ["email-address"],
        firstDetectedAt: ago(index * HOUR + DAY),
        lastDetectedAt: ago(2 * HOUR),
        ...inGroup(GROUP.exports),
      }),
    );
  }
  Object.assign(
    table(DataSecurityIssue).find((row) => {
      return row._id === ID.issue(1);
    }),
    inGroup(GROUP.exports),
  );

  // The billing-tables stack's tables.
  ["invoices", "payments", "refunds", "credits", "ledgers"].forEach(
    (table_, index) => {
      const number = 380 + index;
      table(DataStore).push(
        groupStore(number, {
          name: `billing-${table_}`,
          kind: DataStoreKind.AwsDynamoDbTable,
          family: "Key-value",
          providerResourceId: `arn:aws:dynamodb:eu-west-1:123456789012:table/billing-${table_}`,
          region: "eu-west-1",
          sensitivity: DataSensitivity.Restricted,
          exposure: DataStoreExposure.Private,
          cloudTags: { "aws:cloudformation:stack-name": "billing-tables" },
        }),
      );
      table(DataSecurityIssue).push(
        issue(580 + index, {
          dataStoreId: ID.store(number),
          checkId: "no-point-in-time-recovery",
          evidence: `Point-in-time recovery is off on billing-${table_}.`,
          severity: SecuritySeverity.High,
          firstDetectedAt: ago(9 * DAY),
          lastDetectedAt: ago(2 * HOUR),
          ...inGroup(GROUP.stack),
          ...(index < 2
            ? {
                status: DataSecurityIssueStatus.Resolved,
                resolvedAt: ago((index + 1) * HOUR),
              }
            : {}),
        }),
      );
    },
  );
}

if (hasIssueGroupStores) {
  addIssueGroups();
}

const GROUP_FACTS = {
  [GROUP.module]: {
    cause: "DeclaredCode",
    checkId: "access-not-logged",
    tag: ["module", "static-site"],
    tagRole: "Module",
    code: {
      repositoryId: INFRA_REPOSITORY_ID,
      repositoryName: "acme/infra",
      paths: ["modules/static-site/main.tf", "modules/static-site/logging.tf"],
      codeKind: "Terraform",
      reason: "has-named-file",
    },
    storeKind: DataStoreKind.AwsS3Bucket,
    provider: "aws",
    accountNumber: "123456789012",
    managedAsCode: "Terraform",
  },
  [GROUP.exports]: {
    cause: "Creator",
    checkId: "public-read",
    creator: "role/export-job",
    storeKind: DataStoreKind.AwsS3Bucket,
    provider: "aws",
    region: "eu-west-1",
    accountNumber: "123456789012",
  },
  [GROUP.stack]: {
    cause: "Stack",
    checkId: "no-point-in-time-recovery",
    stackName: "billing-tables",
    storeKind: DataStoreKind.AwsDynamoDbTable,
    provider: "aws",
    region: "eu-west-1",
    accountNumber: "123456789012",
    managedAsCode: 'CloudFormation stack "billing-tables"',
  },
};

// OneUptime AI's names, held to the facts, while the project's AI is on.
const GROUP_NAMES = {
  [GROUP.module]: "the static-site module turns off access logs",
  [GROUP.exports]: "the export-job role makes its buckets public",
  [GROUP.stack]: "the billing-tables stack leaves recovery off",
};

function groupMembers(groupId) {
  return table(DataSecurityIssue).filter((row) => {
    return String(row.dataSecurityIssueGroupId || "") === groupId;
  });
}

function groupFixState(groupId) {
  if (groupId === GROUP.stack) {
    return {
      taskId: BILLING_TASK_ID,
      state: "opened",
      repositoryName: "acme/infra",
      pullRequestUrl: "https://github.com/acme/infra/pull/482",
      pullRequestNumber: 482,
    };
  }
  return groupFixes.get(groupId);
}

function issueGroupJson(groupId) {
  const members = groupMembers(groupId);
  const open = members.filter((row) => {
    return row.status === DataSecurityIssueStatus.Open;
  });
  const fixed = members.filter((row) => {
    return row.status === DataSecurityIssueStatus.Resolved;
  });
  const fix = groupFixState(groupId);
  return {
    groupId,
    checkId: GROUP_FACTS[groupId].checkId,
    cause: GROUP_FACTS[groupId].cause,
    facts: GROUP_FACTS[groupId],
    ...(isAiOn ? { name: GROUP_NAMES[groupId] } : {}),
    issueCount: members.length,
    openIssueCount: open.length,
    fixedIssueCount: fixed.length,
    ...(fix ? { fix } : {}),
  };
}

function issueGroups(body) {
  if (!hasIssueGroups) {
    return { groups: [], largestGroupSize: 0 };
  }
  const asked = Array.isArray(body.groupIds) ? body.groupIds : null;
  const groups = Object.values(GROUP)
    .filter((groupId) => {
      return !asked || asked.includes(groupId);
    })
    .map(issueGroupJson)
    .sort((left, right) => {
      return right.openIssueCount - left.openIssueCount;
    });
  return {
    groups,
    largestGroupSize: groups.reduce((largest, group) => {
      return Math.max(largest, group.issueCount);
    }, 0),
  };
}

function fixStore(row) {
  const store = storeById(row.dataStoreId);
  return {
    issueId: row._id,
    dataStoreId: store._id,
    name: store.name,
    kind: store.kind,
    region: store.region,
  };
}

const VIEWER_PULL_REQUEST_REFUSAL =
  "Asking OneUptime AI for this pull request takes permission to change Data Security issues.";
const VIEWER_CLOUD_REFUSAL =
  "Changing these stores through their cloud connections takes permission to edit data stores.";

// What a group's fix would do now, for the reader.
function issueGroupFixPlan(groupId) {
  const open = groupMembers(groupId).filter((row) => {
    return row.status === DataSecurityIssueStatus.Open;
  });
  const plan = {
    groupId,
    checkId: GROUP_FACTS[groupId].checkId,
    leftOut: [],
    planFingerprint: `fingerprint-${groupId.slice(-4)}`,
  };
  if (groupId === GROUP.module || groupId === GROUP.stack) {
    const facts = GROUP_FACTS[groupId];
    const fix = groupFixState(groupId);
    plan.pullRequest = {
      stores: open.map(fixStore),
      codeKind: groupId === GROUP.module ? "Terraform" : "CloudFormation",
      ...(facts.code
        ? {
            location: {
              repositoryId: facts.code.repositoryId,
              repositoryName: facts.code.repositoryName,
              paths: facts.code.paths,
            },
          }
        : {}),
      candidates:
        role === "viewer"
          ? []
          : [
              {
                repositoryId: INFRA_REPOSITORY_ID,
                name: "infra",
                fullName: "acme/infra",
                reason: "has-named-file",
                matchedPaths: facts.code
                  ? facts.code.paths
                  : ["stacks/billing-tables.yaml"],
                isBest: true,
                canAsk: true,
              },
              {
                repositoryId: uuid("1c100000", 2),
                name: "platform",
                fullName: "acme/platform",
                reason: "has-code-of-kind",
                matchedPaths: [],
                isBest: false,
                canAsk: true,
              },
            ],
      ...(role === "viewer" ? { refusal: VIEWER_PULL_REQUEST_REFUSAL } : {}),
      ...(fix ? { existing: fix } : {}),
    };
    return plan;
  }

  // The export-job role's buckets: one approval, leaving out what it must.
  const included = [];
  for (const row of open) {
    const store = storeById(row.dataStoreId);
    if (store.isPublicByDesign) {
      plan.leftOut.push({
        ...fixStore(row),
        part: "Cloud",
        reason: "PublicByDesign",
        canInclude: false,
      });
      continue;
    }
    if (store.name === "acme-exports-07") {
      plan.leftOut.push({
        ...fixStore(row),
        part: "Cloud",
        reason: "FixWouldBreak",
        canInclude: true,
        breaks: ["role/partner-reporting"],
      });
      continue;
    }
    if (!isResponseOn) {
      plan.leftOut.push({
        ...fixStore(row),
        part: "Cloud",
        reason: "ResponseOff",
        canInclude: false,
        cloudConnectionId: ID.connection(1),
      });
      continue;
    }
    included.push(fixStore(row));
  }
  if (included.length > 0) {
    plan.cloud = {
      action: "Block public access",
      stores: included,
      ...(role === "viewer" ? { refusal: VIEWER_CLOUD_REFUSAL } : {}),
    };
  }
  return plan;
}

// A press of a group's fix: the pull request asked for, or the stores changed.
function fixIssueGroup(groupId, body) {
  const plan = issueGroupFixPlan(groupId);
  const parts = Array.isArray(body.parts) ? body.parts : [];
  const result = { leftOut: plan.leftOut.length };
  if (parts.includes("PullRequest") && plan.pullRequest) {
    if (plan.pullRequest.refusal) {
      result.pullRequest = { message: plan.pullRequest.refusal };
    } else if (plan.pullRequest.existing) {
      result.pullRequest = {
        message:
          "This group's pull request is open already: review it in Code.",
        aiRunId: plan.pullRequest.existing.taskId,
        wasAlreadyAsked: true,
      };
    } else {
      groupFixes.set(groupId, {
        taskId: MODULE_TASK_ID,
        state: "writing",
        repositoryName: "acme/infra",
      });
      result.pullRequest = {
        message:
          "OneUptime AI is working on one pull request for the cause. It will appear under Code, and on each of the group's issues.",
        aiRunId: MODULE_TASK_ID,
      };
    }
  }
  if (parts.includes("Cloud") && plan.cloud) {
    const ticked = Array.isArray(body.includeDataStoreIds)
      ? body.includeDataStoreIds
      : [];
    result.cloud = plan.cloud.refusal
      ? {
          action: plan.cloud.action,
          changed: 0,
          unchanged: 0,
          failed: [],
          refusal: plan.cloud.refusal,
        }
      : {
          action: plan.cloud.action,
          changed:
            plan.cloud.stores.length +
            plan.leftOut.filter((store) => {
              return store.canInclude && ticked.includes(store.dataStoreId);
            }).length,
          unchanged: 0,
          failed: [],
        };
  }
  fixture.groupFixes.push({ groupId, body });
  return result;
}

// The group an issue's analysis points at.
function issueGroupOf(issueId) {
  const row = table(DataSecurityIssue).find((candidate) => {
    return candidate._id === issueId;
  });
  const groupId =
    row && row.dataSecurityIssueGroupId
      ? String(row.dataSecurityIssueGroupId)
      : "";
  return hasIssueGroups && groupId ? issueGroupJson(groupId) : null;
}

/*
 * Each store's open issues, their count, worst severity and highest risk, as
 * the evaluator keeps them on the store: an accepted issue does not count.
 */
for (const store of table(DataStore)) {
  const open = table(DataSecurityIssue).filter((row) => {
    return (
      String(row.dataStoreId) === store._id &&
      row.status === DataSecurityIssueStatus.Open
    );
  });
  store.openIssueCount = open.length;
  store.highestIssueSeverity = open.reduce((worst, row) => {
    return moreSevere(worst, row.severity);
  }, null);
  store.riskScore = open.reduce((highest, row) => {
    return Math.max(highest, row.riskScore);
  }, 0);
}

/*
 * ---------------------------------------------------------------------------
 * The data boundary
 * ---------------------------------------------------------------------------
 */
function failedRead() {
  return new HTTPErrorResponse(
    500,
    { message: "OneUptime could not be reached. Try again in a minute." },
    {},
  );
}

function comparable(value) {
  if (value === null || value === undefined) {
    return value;
  }
  if (value instanceof Date) {
    return value.getTime();
  }
  if (typeof value === "object" && typeof value.toString === "function") {
    const text = value.toString();
    if (text !== "[object Object]") {
      return text;
    }
  }
  return value;
}

function matches(record, query) {
  for (const [key, condition] of Object.entries(query || {})) {
    if (condition === undefined || key === "projectId") {
      continue;
    }
    const actual = record[key];
    if (condition instanceof Includes) {
      const values = (condition.values || []).map((value) => {
        return String(comparable(value));
      });
      if (!values.includes(String(comparable(actual)))) {
        return false;
      }
      continue;
    }
    if (condition instanceof IsNull) {
      if (actual !== null && actual !== undefined) {
        return false;
      }
      continue;
    }
    if (condition instanceof NotNull) {
      if (actual === null || actual === undefined) {
        return false;
      }
      continue;
    }
    if (condition instanceof GreaterThanOrEqual) {
      if (
        actual === null ||
        actual === undefined ||
        comparable(actual) < comparable(condition.value)
      ) {
        return false;
      }
      continue;
    }
    if (condition instanceof NotEqual) {
      if (String(comparable(actual)) === String(comparable(condition.value))) {
        return false;
      }
      continue;
    }
    if (condition instanceof Search) {
      if (
        !String(actual || "")
          .toLowerCase()
          .includes(String(condition.value || "").toLowerCase())
      ) {
        return false;
      }
      continue;
    }
    if (
      condition === null ||
      typeof condition !== "object" ||
      condition instanceof ObjectID ||
      typeof condition.toString === "function"
    ) {
      const expected = comparable(condition);
      if (
        typeof expected !== "object" &&
        String(comparable(actual)) !== String(expected)
      ) {
        return false;
      }
    }
  }
  return true;
}

function sortRecords(records, sort) {
  const entries = Object.entries(sort || {});
  if (entries.length === 0) {
    return records;
  }
  return [...records].sort((left, right) => {
    for (const [key, order] of entries) {
      const a = comparable(left[key]);
      const b = comparable(right[key]);
      if (a === b) {
        continue;
      }
      const direction = order === SortOrder.Descending ? -1 : 1;
      if (a === undefined || a === null) {
        return direction;
      }
      if (b === undefined || b === null) {
        return -direction;
      }
      return a > b ? direction : -direction;
    }
    return 0;
  });
}

// The relations the pages select through a record, joined at read time.
function withRelations(modelName, record) {
  if (
    modelName === tableName(DataSecurityAiDecision) &&
    record.dataSecurityIssueId
  ) {
    const issue = table(DataSecurityIssue).find((row) => {
      return row._id === String(record.dataSecurityIssueId);
    });
    return {
      ...record,
      dataSecurityIssue: issue ? make(DataSecurityIssue, issue) : undefined,
    };
  }
  if (
    record.dataStoreId &&
    (modelName === tableName(DataSecurityIssue) ||
      modelName === tableName(DataStoreFinding) ||
      modelName === tableName(DataStoreAccess) ||
      modelName === tableName(DataSecurityScan))
  ) {
    const store = storeById(record.dataStoreId);
    const joined = {
      ...record,
      dataStore: store ? make(DataStore, store) : undefined,
    };
    if (modelName === tableName(DataSecurityIssue) && record.acceptedByUserId) {
      joined.acceptedByUser = Object.values(people).find((person) => {
        return person._id === String(record.acceptedByUserId);
      });
    }
    return joined;
  }
  if (modelName === tableName(DataSecurityFlow)) {
    const source = record.sourceDataStoreId
      ? storeById(record.sourceDataStoreId)
      : undefined;
    const destination = record.destinationDataStoreId
      ? storeById(record.destinationDataStoreId)
      : undefined;
    return {
      ...record,
      sourceDataStore: source ? make(DataStore, source) : undefined,
      destinationDataStore: destination
        ? make(DataStore, destination)
        : undefined,
    };
  }
  if (modelName === tableName(DataStore) && record.cloudConnectionId) {
    const connection = table(CloudConnection).find((row) => {
      return row._id === String(record.cloudConnectionId);
    });
    return {
      ...record,
      cloudConnection: connection
        ? make(CloudConnection, connection)
        : undefined,
    };
  }
  return record;
}

function knownTable(modelType, kind, extra) {
  const name = tableName(modelType);
  if (!tables.has(name)) {
    fixture.unhandled.push({ kind, modelName: name, ...extra });
    return null;
  }
  return tables.get(name);
}

// A person's picture: their initials on a colour, drawn here, never fetched.
const AVATAR_COLOURS = ["#6366f1", "#0ea5e9", "#10b981"];

UserUtil.getProfilePictureRoute = (userId) => {
  const user = Object.values(people).find((item) => {
    return item._id === String(userId);
  });
  const initials = (user ? user.name.toString() : "?")
    .split(" ")
    .map((part) => {
      return part[0] || "";
    })
    .join("")
    .slice(0, 2);
  const colour =
    AVATAR_COLOURS[
      (user ? Object.values(people).indexOf(user) : 0) % AVATAR_COLOURS.length
    ];
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><rect width="64" height="64" fill="${colour}"/><text x="32" y="41" font-family="Inter,Arial,sans-serif" font-size="24" font-weight="600" fill="#fff" text-anchor="middle">${initials}</text></svg>`;
  return {
    toString: () => {
      return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
    },
  };
};

UserUtil.isMasterAdmin = () => false;
UserUtil.getUserId = () => new ObjectID(people.maya._id);
UserUtil.getName = () => people.maya.name;
UserUtil.getEmail = () => people.maya.email;
PermissionUtil.getAllPermissions = () => [...rolePermissions];
ProjectUtil.getCurrentProjectId = () => new ObjectID(PROJECT_ID);
ProjectUtil.getCurrentProject = () => project;
ModelAPI.getCommonHeaders = () => ({ tenantid: PROJECT_ID });

Realtime.listenToModelEvent = () => {
  return () => {};
};
Realtime.listenToAnalyticsModelEvent = () => {
  return () => {};
};

ModelAPI.getItem = async (options) => {
  const modelName = tableName(options.modelType);
  const id = options.id?.toString();
  fixture.getItemRequests.push({ modelName, id });
  if (isFailing) {
    throw failedRead();
  }
  const known = knownTable(options.modelType, "getItem", { id });
  const record = known?.records.find((item) => {
    return String(item._id) === id;
  });
  return record
    ? make(options.modelType, withRelations(modelName, record))
    : null;
};

ModelAPI.getList = async (options) => {
  const modelName = tableName(options.modelType);
  const skip = Number(options.skip || 0);
  const limit = Number(options.limit || 10);
  fixture.listRequests.push({
    modelName,
    query: serialize(options.query),
    sort: serialize(options.sort),
    skip,
    limit,
  });
  if (isFailing) {
    throw failedRead();
  }
  const known = knownTable(options.modelType, "getList", {
    query: serialize(options.query),
  });
  const records = sortRecords(
    (known?.records || []).filter((record) => {
      return matches(record, options.query);
    }),
    options.sort,
  );
  return {
    data: records.slice(skip, skip + limit).map((record) => {
      return make(options.modelType, withRelations(modelName, record));
    }),
    count: records.length,
    skip,
    limit,
  };
};

async function countOf(options) {
  const modelName = tableName(options.modelType);
  fixture.countRequests.push({ modelName, query: serialize(options.query) });
  if (isFailing) {
    throw failedRead();
  }
  const known = knownTable(options.modelType, "count", {
    query: serialize(options.query),
  });
  return (known?.records || []).filter((record) => {
    return matches(record, options.query);
  }).length;
}

ModelAPI.count = countOf;
ModelAPI.getCount = countOf;

/*
 * A grouped count (POST <path>/count-by-group, #12436), which the Data
 * Flows page reads each kind's number from in one read (#12442), as
 * DatabaseService.countByGroup answers it: the records the query matches,
 * grouped by the columns named - each group's values, null where a record
 * holds none, and how many records hold them - the largest group first, at
 * most COUNT_BY_GROUP_MAX_GROUPS of them. Columns it cannot group by are
 * refused as the server refuses them (a BadDataException, 400).
 */
ModelAPI.countByGroup = async (options) => {
  const modelName = tableName(options.modelType);
  fixture.countRequests.push({
    modelName,
    query: serialize(options.query),
    groupBy: serialize(options.groupBy),
  });
  if (isFailing) {
    throw failedRead();
  }
  let columns;
  try {
    columns = parseCountByGroupColumns(options.groupBy);
  } catch (error) {
    throw new HTTPErrorResponse(400, { message: error.message }, {});
  }
  const known = knownTable(options.modelType, "countByGroup", {
    query: serialize(options.query),
    groupBy: columns,
  });
  const groups = new Map();
  for (const record of known?.records || []) {
    if (!matches(record, options.query)) {
      continue;
    }
    const values = {};
    for (const column of columns) {
      const value = comparable(record[column]);
      values[column] = value === undefined ? null : value;
    }
    const key = JSON.stringify(values);
    const group = groups.get(key) || { values, count: 0 };
    group.count += 1;
    groups.set(key, group);
  }
  // The largest first; their values keep two of one size in order.
  const largestFirst = [...groups.entries()]
    .sort(([keyA, a], [keyB, b]) => {
      return b.count - a.count || keyA.localeCompare(keyB);
    })
    .map(([, group]) => {
      return group;
    });
  return {
    groups: largestFirst.slice(0, COUNT_BY_GROUP_MAX_GROUPS),
    hasMore: largestFirst.length > COUNT_BY_GROUP_MAX_GROUPS,
  };
};

ModelAPI.updateById = async (options) => {
  const modelName = tableName(options.modelType);
  fixture.updates.push({
    modelName,
    id: String(options.id),
    data: serialize(options.data),
  });
  const known = knownTable(options.modelType, "updateById", {
    id: String(options.id),
  });
  const record = known?.records.find((item) => {
    return String(item._id) === String(options.id);
  });
  if (record) {
    Object.assign(record, options.data);
    // A confirmed finding counts as High, as DataStoreFindingService sets it.
    if (modelName === "DataStoreFinding" && options.data.isConfirmed === true) {
      record.confidence = "High";
    }
  }
  return new HTTPResponse(200, {}, {});
};

ModelAPI.create = async (options) => {
  const modelName = tableName(options.modelType);
  fixture.creates.push({ modelName, data: serialize(options.model) });
  fixture.unhandled.push({ kind: "create", modelName });
  return new HTTPResponse(200, { _id: uuid("f0000000", 1) }, {});
};

/*
 * Data Security's own routes (Server/API/DataSecurityAPI.ts): the
 * Overview's figures, worked out from the tables above, and the response
 * actions of the bucket.
 */
function overview() {
  const stores = table(DataStore).filter((store) => {
    return !store.isArchived;
  });
  const openIssues = table(DataSecurityIssue).filter((row) => {
    return row.status === DataSecurityIssueStatus.Open;
  });
  const bySensitivity = {
    [DataSensitivity.Restricted]: 0,
    [DataSensitivity.Confidential]: 0,
    [DataSensitivity.Internal]: 0,
    [DataSensitivity.Public]: 0,
  };
  for (const store of stores) {
    bySensitivity[store.sensitivity] =
      (bySensitivity[store.sensitivity] || 0) + 1;
  }
  const bySeverity = {
    [SecuritySeverity.Critical]: 0,
    [SecuritySeverity.High]: 0,
    [SecuritySeverity.Medium]: 0,
    [SecuritySeverity.Low]: 0,
  };
  for (const row of openIssues) {
    bySeverity[row.severity] = (bySeverity[row.severity] || 0) + 1;
  }
  const trend = [];
  for (let day = 29; day >= 0; day--) {
    const date = new Date(NOW.getTime() - day * DAY);
    const opened = table(DataSecurityIssue).filter((row) => {
      return (
        Math.floor((NOW.getTime() - row.firstDetectedAt.getTime()) / DAY) ===
        day
      );
    }).length;
    trend.push({
      day: date.toISOString().slice(0, 10),
      opened,
      resolved: stores.length === 0 ? 0 : day === 6 ? 2 : day === 1 ? 1 : 0,
    });
  }
  const byCategory = new Map();
  for (const store of stores) {
    for (const category of store.dataCategories || []) {
      byCategory.set(category, (byCategory.get(category) || 0) + 1);
    }
  }
  const telemetryStoreIds = new Set(
    stores
      .filter((store) => {
        return store.provider === "oneuptime";
      })
      .map((store) => {
        return store._id;
      }),
  );
  const telemetryFindings = table(DataStoreFinding).filter((row) => {
    return telemetryStoreIds.has(String(row.dataStoreId));
  });
  return {
    storeCount: stores.length,
    evaluatedStoreCount: stores.filter((store) => {
      return Boolean(store.configurationReadAt || store.contentScannedAt);
    }).length,
    contentScannedStoreCount: stores.filter((store) => {
      return Boolean(store.contentScannedAt);
    }).length,
    storesBySensitivity: bySensitivity,
    storesByCategory: [...byCategory.entries()].map(
      ([category, storeCount]) => {
        return { category, storeCount };
      },
    ),
    exposedSensitiveStoreCount: stores.filter((store) => {
      return (
        [DataSensitivity.Restricted, DataSensitivity.Confidential].includes(
          store.sensitivity,
        ) &&
        [DataStoreExposure.Public, DataStoreExposure.OtherAccounts].includes(
          store.exposure,
        )
      );
    }).length,
    openIssuesBySeverity: bySeverity,
    topIssues: [...openIssues]
      .sort((a, b) => {
        return b.riskScore - a.riskScore;
      })
      .slice(0, 5)
      .map((row) => {
        return {
          issueId: row._id,
          title: row.title,
          severity: row.severity,
          riskScore: row.riskScore,
          checkId: row.checkId,
          dataStoreId: String(row.dataStoreId),
          dataStoreName: storeById(row.dataStoreId).name,
        };
      }),
    issueTrend: trend,
    telemetryFindingCount: telemetryFindings.length,
    unscrubbedTelemetryFindingCount: telemetryFindings.filter((row) => {
      return !row.isScrubbed;
    }).length,
    connectionsWithoutContentAccess: 0,
    hasCloudConnection: table(CloudConnection).length > 0,
  };
}

/*
 * Compliance, scored as the server scores it (DataSecurityAPI.getCompliance):
 * every framework, from the stores and their open issues.
 */
function compliance() {
  const stores = table(DataStore)
    .filter((store) => {
      return !store.isArchived;
    })
    .map((store) => {
      return {
        id: store._id,
        dataTypeIds: store.dataTypeIds || [],
        subjectCountries: store.subjectCountries || [],
        isEvaluated: Boolean(
          store.configurationReadAt || store.contentScannedAt,
        ),
      };
    });
  const openIssues = table(DataSecurityIssue)
    .filter((row) => {
      return row.status === DataSecurityIssueStatus.Open;
    })
    .map((row) => {
      return { storeId: String(row.dataStoreId), checkId: row.checkId };
    });
  return {
    frameworks: ALL_COMPLIANCE_FRAMEWORKS.map((framework) => {
      return {
        ...scoreComplianceFramework(framework, stores, openIssues),
        fullName: COMPLIANCE_FRAMEWORK_INFO[framework].fullName,
        scope: COMPLIANCE_FRAMEWORK_INFO[framework].scope,
      };
    }),
  };
}

// Every action the bucket's kind can take, as the server lists them.
function responseActions(dataStoreId) {
  const store = storeById(dataStoreId);
  if (!store || store.kind !== DataStoreKind.AwsS3Bucket) {
    return { actions: [] };
  }
  return {
    actions: getDataSecurityResponseActions(store.kind).map((action) => {
      return {
        action,
        isAvailable: isResponseOn,
        unavailableReason: isResponseOn
          ? undefined
          : DataSecurityResponseUnavailableReason.ResponseOff,
      };
    }),
    cloudConnectionId: isResponseOn ? undefined : ID.connection(1),
  };
}

// What each action the bucket can take does to it, in the server's words.
const RESPONSES = {
  [DataSecurityResponseAction.BlockPublicAccess]: (store) => {
    store.exposure = DataStoreExposure.Private;
    store.posture = {
      ...store.posture,
      publicRead: false,
      blockPublicAccess: true,
    };
    return `Turned on all four Block Public Access settings of bucket ${store.name}.`;
  },
  [DataSecurityResponseAction.TurnOnVersioning]: (store) => {
    store.posture = { ...store.posture, versioning: true };
    return `Turned on versioning for bucket ${store.name}: an object overwritten or deleted from now on can be restored from its earlier version.`;
  },
  [DataSecurityResponseAction.TurnOffObjectAcls]: (store) => {
    store.posture = { ...store.posture, uniformAccess: true };
    return `Turned off object ACLs for bucket ${store.name}: the bucket's policy alone decides who reads it now.`;
  },
};

function respond(dataStoreId, body) {
  const store = storeById(dataStoreId);
  const summary = RESPONSES[body.action](store);
  const next = table(DataStoreFeed).length + 1;
  table(DataStoreFeed).push({
    _id: ID.feed(100 + next),
    projectId,
    dataStoreId: new ObjectID(store._id),
    dataStoreFeedEventType: DataStoreFeedEventType.ResponseActionTaken,
    displayColor: Green500,
    feedInfoInMarkdown: `**${body.action}**, through the store's cloud connection: ${summary} The store is being checked again.`,
    postedAt: new Date(),
    user: people.maya,
    userId: new ObjectID(ID.user(1)),
  });
  if (body.dataSecurityIssueId) {
    table(DataSecurityIssueFeed).push({
      _id: ID.feed(200 + next),
      projectId,
      dataSecurityIssueId: new ObjectID(body.dataSecurityIssueId),
      dataSecurityIssueFeedEventType:
        DataSecurityIssueFeedEventType.ResponseActionTaken,
      displayColor: Green500,
      feedInfoInMarkdown: `**${body.action}** on the store, through its cloud connection: ${summary} The store is being checked again.`,
      postedAt: new Date(),
      user: people.maya,
      userId: new ObjectID(ID.user(1)),
    });
  }
  return { changed: true, summary };
}

/*
 * The records a telemetry finding's data was found in, as the server
 * answers them (TelemetryFindingOccurrences): the very log lines of the
 * checkout service the last scan found it in (#9549), each with its line -
 * the data masked and marked, any other sensitive value masked - two in a
 * request's trace and the rest written outside any request. The phone
 * number's were found two days ago and are no longer kept.
 */
const CHECKOUT_TRACE = "4bf92f3577b34da6a3ce929d0e0e4736";

function occurrences(findingId) {
  const until = NOW.toISOString();
  const finding = table(DataStoreFinding).find((row) => {
    return row._id === findingId;
  });
  const lastSeenAt = finding?.lastSeenAt
    ? new Date(finding.lastSeenAt).toISOString()
    : until;
  const line = (minutesAgo, data) => {
    return {
      time: ago(minutesAgo * MINUTE).toISOString(),
      recordKind: "Log",
      serviceId: ID.service(1),
      ...data,
    };
  };
  const text = (value) => {
    return { kind: "Text", text: value };
  };
  const match = (value) => {
    return { kind: "Match", text: value };
  };
  const masked = (value) => {
    return { kind: "Masked", text: value };
  };
  const excerpt = (parts, extra = {}) => {
    return { parts, isCutAtStart: false, isCutAtEnd: false, ...extra };
  };
  const kept = (records) => {
    return {
      occurrences: records,
      since: records.length ? records[records.length - 1].time : lastSeenAt,
      until: records.length ? records[0].time : lastSeenAt,
      recordsRead: records.length,
      isComplete: true,
      source: "SampledRecords",
      lastSeenAt,
    };
  };

  if (findingId === ID.finding(3)) {
    return kept([
      line(41, {
        traceId: CHECKOUT_TRACE,
        spanId: "00f067aa0ba902b7",
        severity: "Info",
        maskedValue: "k***@a*************.example",
        excerpt: excerpt([
          text("Sent order receipt to "),
          match("k***@a*************.example"),
          text(" for order 4417 (3 items)"),
        ]),
      }),
      line(42, {
        traceId: "a3ce929d0e0e47364bf92f3577b34da6",
        spanId: "53995c3f42cd8ad8",
        severity: "Warning",
        maskedValue: "j***@a********.com",
        excerpt: excerpt(
          [
            text("Payment declined for "),
            match("j***@a********.com"),
            text(" with card "),
            masked("**** **** **** 0609"),
            text(", retrying in 30 s"),
          ],
          { isCutAtEnd: true },
        ),
      }),
      line(44, {
        severity: "Info",
        maskedValue: "m***@b******.io",
        excerpt: excerpt([
          text("Newsletter sign-up from "),
          match("m***@b******.io"),
        ]),
      }),
      line(47, {
        severity: "Info",
        maskedValue: "s***@n*******.org",
        excerpt: excerpt([
          text("Password reset link sent to "),
          match("s***@n*******.org"),
        ]),
      }),
      line(52, {
        severity: "Error",
        maskedValue: "r***@a*************.example",
        excerpt: excerpt([
          text("SMTP 550 rejected "),
          match("r***@a*************.example"),
          text(": mailbox unavailable"),
        ]),
      }),
    ]);
  }

  if (findingId === ID.finding(8)) {
    return kept([
      line(40, {
        traceId: CHECKOUT_TRACE,
        spanId: "00f067aa0ba902b7",
        severity: "Info",
        maskedValue: "81.***.***.***",
        excerpt: excerpt([match("81.***.***.***")], {
          field: "http.client_ip",
        }),
      }),
    ]);
  }

  // Found by a scan whose records the logs' retention has since let go.
  return kept([]);
}

/*
 * ---------------------------------------------------------------------------
 * Scrub It, said before it is done (#10433)
 * ---------------------------------------------------------------------------
 *
 * Security Events reads none of this project's logs or spans: the fixture
 * models no Security Events source. So no IP Address rule keeps an address
 * from it (#10396), and Scrub It redacts an IP address rather than hashing
 * it.
 */

// The scrub rule pattern of each data type that has one, as a rule names it.
const SCRUB_PATTERN_OF_DATA_TYPE = new Map(
  Object.entries(DATA_TYPE_OF_SCRUB_PATTERN_TYPE).map(
    ([patternType, dataTypeId]) => {
      return [dataTypeId, patternType];
    },
  ),
);

// The team's own rule that already hides a finding's data: the phone numbers.
const TEAM_SCRUB_RULES = {
  [ID.finding(9)]: {
    id: uuid("1c300000", 1),
    name: "Mask phone numbers",
    signal: "log",
  },
};

// The rules Scrub It made here, by finding: asked again, it names the one it made.
const madeScrubRules = new Map();

/*
 * What a planned rule was proven on (#10366): the records the finding was
 * seen in, run through ingest's own code. Counts only, never a value. The
 * client addresses' place also holds the "-" the load balancer's health
 * checks are logged with, which the rule leaves alone.
 */
const SCRUB_PROOFS = {
  [ID.finding(8)]: {
    recordsRead: 64,
    findingRecordsRead: 1,
    valuesWithData: 50,
    valuesStillWithData: 0,
    otherValues: 14,
    otherValuesChanged: 0,
  },
  [ID.finding(3)]: {
    recordsRead: 384,
    findingRecordsRead: 5,
    valuesWithData: 18,
    valuesStillWithData: 0,
    otherValues: 366,
    otherValuesChanged: 0,
  },
};

// A telemetry store's service, as the scanner names its stores: "checkout · Logs".
function serviceNameOf(store) {
  return (store.name || "").split(" · ")[0];
}

/*
 * The rule Scrub It would make for a finding in a service's logs, as the
 * server plans it (TelemetryScrubPlanner.planScrubRuleCandidates,
 * TelemetryScrubCoverage.nameScrubItRule): the data type's own pattern, in
 * the part of the log it sits in, for the service it was seen in - an IP
 * address redacted, since Security Events reads none of these logs,
 * personal data masked, anything else redacted - and named after those
 * parts and the service. Null for one the fixture does not model.
 */
function scrubPlan(finding, store) {
  const target = getScrubTarget(store.kind, (finding.location || "").trim());
  const patternType = SCRUB_PATTERN_OF_DATA_TYPE.get(finding.dataTypeId);
  if (!target || target.signal !== "log" || !patternType || !store.serviceId) {
    return null;
  }
  const isBody = target.field === ScrubbedField.Body;
  const serviceName = serviceNameOf(store);
  let scrubAction = LogScrubAction.Redact;
  if (
    patternType !== LogScrubPatternType.IPAddress &&
    isPersonalDataCategory(finding.dataCategory)
  ) {
    scrubAction = LogScrubAction.Mask;
  }
  return {
    target,
    rule: {
      signal: "log",
      name: `Data Security: ${finding.dataTypeName} in ${isBody ? "log bodies" : "log attributes"} of ${serviceName}`,
      scrubAction,
      patternType,
      fieldsToScrub: isBody ? LogScrubField.Body : LogScrubField.Attributes,
      dataTypeName: finding.dataTypeName,
      serviceId: store.serviceId.toString(),
      serviceName,
      ...(SCRUB_PROOFS[finding._id]
        ? { proof: SCRUB_PROOFS[finding._id] }
        : {}),
    },
  };
}

/*
 * What reads the data a planned rule would hide, as the server finds it
 * (TelemetryFieldReaders): a monitor that groups the checkout service's
 * failed requests by the client's address, which would see what the rule
 * leaves in its place. Nothing else reads it, and Security Events reads
 * none of the project's telemetry.
 */
function scrubRuleReaders(target) {
  const kinds = getEmptyTelemetryFieldReadersByKind(true);
  if (target.key === "http.client_ip") {
    kinds[TelemetryFieldReaderKind.Monitor].readers.push({
      id: uuid("1c400000", 1),
      name: "Checkout errors by client IP",
      reads: [
        {
          part: TelemetryFieldPart.Attributes,
          key: "http.client_ip",
          use: TelemetryFieldUse.GroupBy,
        },
      ],
    });
  }
  return {
    kinds,
    securityEvents: { isChecked: true, sources: [], loses: [] },
  };
}

function findingAndStore(findingId) {
  const finding = table(DataStoreFinding).find((row) => {
    return row._id === findingId;
  });
  return { finding, store: finding ? storeById(finding.dataStoreId) : null };
}

/*
 * What Scrub It would do for a finding, for its dialog to say before the
 * rule is made, as the server answers (DataSecurityAPI's scrubImpact,
 * TelemetryScrubImpact.getScrubItImpact): the rule that already hides the
 * data, or the rule it would make and what reads what it would hide. A
 * finding in a cloud store, not in telemetry, is refused in the server's
 * words.
 */
function scrubImpact(findingId) {
  const { finding, store } = findingAndStore(findingId);
  if (!finding || !store) {
    return new HTTPErrorResponse(400, { message: "Finding not found." }, {});
  }
  if (!TELEMETRY_DATA_STORE_KINDS.includes(store.kind)) {
    return new HTTPErrorResponse(
      400,
      {
        message:
          "Scrub It hides data in telemetry as it arrives; this finding is in a data store, not in telemetry.",
      },
      {},
    );
  }
  const existingRule =
    madeScrubRules.get(findingId) || TEAM_SCRUB_RULES[findingId];
  if (existingRule) {
    return new HTTPResponse(200, { isAvailable: true, existingRule }, {});
  }
  const plan = scrubPlan(finding, store);
  if (!plan) {
    fixture.unhandled.push({ kind: "scrub-impact", findingId });
    return new HTTPResponse(200, {}, {});
  }
  return new HTTPResponse(
    200,
    {
      isAvailable: true,
      rule: plan.rule,
      readers: scrubRuleReaders(plan.target),
    },
    {},
  );
}

// Scrub It: the finding is hidden at ingest from now on, by the rule its dialog named.
function scrub(findingId) {
  const { finding, store } = findingAndStore(findingId);
  const plan = finding && store ? scrubPlan(finding, store) : null;
  if (!plan) {
    fixture.unhandled.push({ kind: "scrub", findingId });
    return {};
  }
  finding.isScrubbed = true;
  const made = {
    id: uuid("1c300000", 2 + madeScrubRules.size),
    name: plan.rule.name,
    signal: plan.rule.signal,
  };
  madeScrubRules.set(findingId, made);
  return {
    signal: made.signal,
    scrubRuleId: made.id,
    scrubRuleName: made.name,
  };
}

/*
 * The IP Address rules that keep Security Events from naming an attacker's
 * address (#10396), as the server answers (ScrubRuleAddressesAPI): none,
 * since Security Events reads none of the project's logs or spans. A
 * Security Viewer, who may not read scrub rules, is refused, and the page
 * then names no rule.
 */
function scrubRulesHidingAddresses() {
  if (role === "viewer") {
    return new HTTPErrorResponse(
      403,
      {
        message:
          "You do not have permission to read scrub rules, so OneUptime does not say which of them hide addresses from Security Events.",
      },
      {},
    );
  }
  return new HTTPResponse(
    200,
    { isChecked: true, signalsRead: [], rules: [] },
    {},
  );
}

/*
 * The GDPR record of processing on Compliance, as the server writes it
 * (DataSecurityAPI.getRecordOfProcessing): a row for each store that holds
 * personal data, with the data types it holds by the catalog's names, the
 * frameworks they fall under, and its owners by name. This project keeps
 * none of the stores OneUptime declares for a project's security: it does
 * not use Security Events.
 */
function recordOfProcessing() {
  const ownersOf = (storeId) => {
    return table(DataStoreOwnerUser)
      .filter((row) => {
        return String(row.dataStoreId) === storeId;
      })
      .map((row) => {
        return row.user?.name?.toString() || "";
      })
      .filter(Boolean);
  };
  return {
    rows: table(DataStore)
      .filter((store) => {
        return (
          !store.isArchived &&
          (store.dataCategories || []).some(isPersonalDataCategory)
        );
      })
      .map((store) => {
        const frameworks = new Set();
        for (const dataTypeId of store.dataTypeIds || []) {
          const dataType = getBuiltInDataType(dataTypeId);
          for (const framework of dataType?.frameworks || []) {
            frameworks.add(framework);
          }
        }
        return {
          dataStoreId: store._id,
          name: store.name || "",
          kind: store.kind || "",
          provider: store.provider || "",
          region: store.region || "",
          environment: store.environment || "",
          sensitivity:
            store.sensitivityOverride ||
            store.sensitivity ||
            DataSensitivity.Public,
          dataCategories: store.dataCategories || [],
          dataTypeNames: (store.dataTypeIds || []).map((dataTypeId) => {
            return getBuiltInDataType(dataTypeId)?.name || dataTypeId;
          }),
          owners: ownersOf(store._id),
          purpose: store.purpose || "",
          retention: store.retention || "",
          frameworks: [...frameworks],
        };
      }),
  };
}

const ROUTE = {
  overview: DATA_SECURITY_API_ROUTES.overview,
  compliance: DATA_SECURITY_API_ROUTES.compliance,
  responseActions: DATA_SECURITY_API_ROUTES.responseActions(":id"),
  respond: DATA_SECURITY_API_ROUTES.respond(":id"),
  explain: DATA_SECURITY_API_ROUTES.explainIssue(":id"),
  issueAnalysis: DATA_SECURITY_API_ROUTES.issueAnalysis(":id"),
  occurrences: DATA_SECURITY_API_ROUTES.findingOccurrences(":id"),
  scrub: DATA_SECURITY_API_ROUTES.scrubFinding(":id"),
  // What Scrub It would do, before it is done (#10433).
  scrubImpact: DATA_SECURITY_API_ROUTES.scrubImpact(":id"),
  // The IP Address rules that hide addresses from Security Events (#10396).
  scrubRulesHidingAddresses: SCRUB_RULES_HIDING_ADDRESSES_API_PATH,
  // The record of processing on Compliance (#10398).
  recordOfProcessing: DATA_SECURITY_API_ROUTES.recordOfProcessing,
  approveAiProposal: DATA_SECURITY_API_ROUTES.approveAiProposal(":id"),
  dismissAiProposal: DATA_SECURITY_API_ROUTES.dismissAiProposal(":id"),
  undoAiProposal: DATA_SECURITY_API_ROUTES.undoAiProposal(":id"),
  // One decision for every finding like it (#10372).
  similarFindings: DATA_SECURITY_API_ROUTES.similarFindings(":id"),
  applyToSimilar: DATA_SECURITY_API_ROUTES.applyToSimilarFindings(":id"),
  // Issues with one cause (#10370).
  issueGroups: DATA_SECURITY_API_ROUTES.issueGroups,
  issueGroupFixPlan: DATA_SECURITY_API_ROUTES.issueGroupFixPlan(":id"),
  fixIssueGroup: DATA_SECURITY_API_ROUTES.fixIssueGroup(":id"),
  // Where an issue's fix in code stands, under How to Fix (#10367).
  issueCodeFix: DATA_SECURITY_API_ROUTES.issueCodeFix(":id"),
};

// What Data Security → AI's notice reads: AI is on, with a provider to use.
const AI_PROVIDERS = {
  isAIEnabledForProject: true,
  defaultProviderId: "9d9d9d9d-0000-4000-8000-000000000001",
  providers: [
    {
      id: "9d9d9d9d-0000-4000-8000-000000000001",
      name: "OneUptime AI",
      isGlobal: true,
      isDefault: false,
    },
  ],
};

/*
 * A press on a proposal, as the server answers it: a Security Viewer may
 * not, and the proposal moves on - made, dismissed or undone.
 */
function actOnProposal(proposalId, status) {
  if (role === "viewer") {
    return new HTTPErrorResponse(
      403,
      { message: "You do not have permission to do this in Data Security." },
      {},
    );
  }
  const proposal = table(DataSecurityAiProposal).find((row) => {
    return row._id === proposalId;
  });
  if (!proposal) {
    return new HTTPErrorResponse(
      404,
      { message: "This proposal was not found." },
      {},
    );
  }
  proposal.status = status;
  return new HTTPResponse(
    200,
    { proposalId, status, waitsForSecondApproval: false },
    {},
  );
}

// "/data-security/store/:id/respond" against a request's path.
function idOf(pattern, pathname) {
  const [before, after] = pattern.split(":id");
  const start = pathname.indexOf(before);
  if (start === -1 || !pathname.endsWith(after)) {
    return null;
  }
  return pathname.slice(start + before.length, pathname.length - after.length);
}

async function handleApi(method, options) {
  const url = options.url.toString();
  const body = options.data ? serialize(options.data) : {};
  fixture.apiRequests.push({ method, url, body });
  const pathname = new window.URL(url).pathname;

  if (isFailing) {
    throw failedRead();
  }

  if (method === "POST" && pathname.endsWith(ROUTE.overview)) {
    return new HTTPResponse(200, overview(), {});
  }

  if (method === "POST" && pathname.endsWith(ROUTE.compliance)) {
    return new HTTPResponse(200, compliance(), {});
  }

  if (method === "POST" && pathname.endsWith(ROUTE.recordOfProcessing)) {
    return new HTTPResponse(200, recordOfProcessing(), {});
  }

  if (method === "POST" && pathname.endsWith(ROUTE.scrubRulesHidingAddresses)) {
    return scrubRulesHidingAddresses();
  }

  const actionsFor = idOf(ROUTE.responseActions, pathname);
  if (method === "POST" && actionsFor) {
    return new HTTPResponse(200, responseActions(actionsFor), {});
  }

  const respondTo = idOf(ROUTE.respond, pathname);
  if (method === "POST" && respondTo) {
    if (role === "viewer") {
      return new HTTPErrorResponse(
        403,
        {
          message:
            "You need one of these permissions: Security Member, Security Admin.",
        },
        {},
      );
    }
    return new HTTPResponse(200, respond(respondTo, body), {});
  }

  // OneUptime AI's analysis the issue keeps, read with no model call (#10369).
  const analysisOf = idOf(ROUTE.issueAnalysis, pathname);
  if (method === "POST" && analysisOf) {
    const analysis = issueAnalysis(analysisOf);
    // An analysis points at the group of issues its issue is one of (#10370).
    return new HTTPResponse(
      200,
      { analysis, group: analysis ? issueGroupOf(analysisOf) : null },
      {},
    );
  }

  /*
   * Analyze Again: with nothing the analysis rests on changed, the server
   * keeps it and asks OneUptime AI nothing. The fixture has no model, so an
   * issue with no analysis gets none.
   */
  const explainOf = idOf(ROUTE.explain, pathname);
  if (method === "POST" && explainOf) {
    const analysis = issueAnalysis(explainOf);
    return new HTTPResponse(
      200,
      { markdown: "", analysis, isNew: false, group: issueGroupOf(explainOf) },
      {},
    );
  }

  const occurrencesOf = idOf(ROUTE.occurrences, pathname);
  if (method === "POST" && occurrencesOf) {
    // A Security Viewer does not read masked samples, nor the records.
    if (role === "viewer") {
      return new HTTPErrorResponse(
        403,
        { message: "You do not have permission to do this in Data Security." },
        {},
      );
    }
    return new HTTPResponse(200, occurrences(occurrencesOf), {});
  }

  // Asked by whoever may press Scrub It, as the press itself is.
  const impactOf = idOf(ROUTE.scrubImpact, pathname);
  if (method === "POST" && impactOf) {
    if (role === "viewer") {
      return new HTTPErrorResponse(
        403,
        { message: "You do not have permission to do this in Data Security." },
        {},
      );
    }
    return scrubImpact(impactOf);
  }

  const scrubOf = idOf(ROUTE.scrub, pathname);
  if (method === "POST" && scrubOf) {
    if (role === "viewer") {
      return new HTTPErrorResponse(
        403,
        { message: "You do not have permission to do this in Data Security." },
        {},
      );
    }
    return new HTTPResponse(200, scrub(scrubOf), {});
  }

  // The findings like one just decided, and the same decision on the ticked ones (#10372).
  const similarTo = idOf(ROUTE.similarFindings, pathname);
  if (method === "POST" && similarTo) {
    return new HTTPResponse(200, similarFindings(similarTo), {});
  }

  const applyFrom = idOf(ROUTE.applyToSimilar, pathname);
  if (method === "POST" && applyFrom) {
    if (role === "viewer") {
      return new HTTPErrorResponse(
        403,
        { message: "You do not have permission to do this in Data Security." },
        {},
      );
    }
    const ids = Array.isArray(body.findingIds) ? body.findingIds : [];
    return new HTTPResponse(
      200,
      {
        decision: similarFindings(applyFrom).decision,
        applied: ids.length,
        skipped: 0,
      },
      {},
    );
  }

  // Issues with one cause (#10370): the groups, a group's fix, and a press of it.
  if (method === "POST" && pathname.endsWith(ROUTE.issueGroups)) {
    return new HTTPResponse(200, issueGroups(body), {});
  }

  const planOf = idOf(ROUTE.issueGroupFixPlan, pathname);
  if (method === "POST" && planOf) {
    return new HTTPResponse(200, issueGroupFixPlan(planOf), {});
  }

  const fixOf = idOf(ROUTE.fixIssueGroup, pathname);
  if (method === "POST" && fixOf) {
    return new HTTPResponse(200, fixIssueGroup(fixOf, body), {});
  }

  /*
   * Where the issue's fix in code stands (#10367), as the server reads it
   * (Server/Utils/DataSecurity/DataSecurityIssueCodeFix): no issue here
   * has had Fix with AI asked for it, and none is a secret seen in the
   * telemetry, so there is no fix and nowhere a secret was seen to say.
   */
  const codeFixOf = idOf(ROUTE.issueCodeFix, pathname);
  if (method === "POST" && codeFixOf) {
    const issue = table(DataSecurityIssue).find((row) => {
      return row._id === codeFixOf;
    });
    if (!issue) {
      return new HTTPErrorResponse(404, { message: "Issue not found." }, {});
    }
    return new HTTPResponse(200, { fix: null }, {});
  }

  if (method === "POST" && pathname.endsWith("/ai-chat/providers")) {
    return new HTTPResponse(200, AI_PROVIDERS, {});
  }

  const approveOf = idOf(ROUTE.approveAiProposal, pathname);
  if (method === "POST" && approveOf) {
    return actOnProposal(approveOf, DataSecurityAiProposalStatus.Applied);
  }

  const dismissOf = idOf(ROUTE.dismissAiProposal, pathname);
  if (method === "POST" && dismissOf) {
    return actOnProposal(dismissOf, DataSecurityAiProposalStatus.Dismissed);
  }

  const undoOf = idOf(ROUTE.undoAiProposal, pathname);
  if (method === "POST" && undoOf) {
    return actOnProposal(undoOf, DataSecurityAiProposalStatus.Undone);
  }

  fixture.unhandled.push({ kind: "api", method, url });
  return new HTTPResponse(200, {}, {});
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

// The production helpers, handed the page's i18next instance before it starts.
followLanguageForPage(i18next);
followLanguageForDates(i18next);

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

/*
 * ---------------------------------------------------------------------------
 * Router
 * ---------------------------------------------------------------------------
 */
const pageProps = {
  currentProject: project,
  hasPaymentMethod: true,
};

function Shell() {
  const location = useLocation();
  Navigation.setNavigateHook(useNavigate());
  Navigation.setLocation(location);
  Navigation.setParams(useParams());
  return <DataSecurityRoutes {...pageProps} />;
}

function FixtureApp() {
  const location = useLocation();
  Navigation.setNavigateHook(useNavigate());
  Navigation.setLocation(location);

  return (
    <>
      <header
        data-testid="fixture-header"
        className="flex flex-wrap items-center justify-between gap-3 border-b border-gray-200 bg-white px-4 py-4 sm:px-6 dark:border-gray-800 dark:bg-gray-900"
      >
        <div className="flex items-center gap-5">
          <span className="text-lg font-semibold text-gray-900 dark:text-gray-100">
            OneUptime
          </span>
          <span className="text-sm text-gray-500 dark:text-gray-400">
            Acme Commerce
          </span>
        </div>
        <span
          data-testid="synthetic-banner"
          className="text-xs text-gray-500 dark:text-gray-400"
        >
          Preview workspace · Synthetic data
        </span>
      </header>
      <div className="mx-auto max-w-[1440px] px-4 sm:px-8">
        <Routes>
          <Route
            path={RouteMap[PageMap.DATA_SECURITY_ROOT].toString()}
            element={<Shell />}
          />
          <Route
            path="*"
            element={
              <p
                data-testid="stub-page"
                className="py-12 text-sm text-gray-600"
              >
                Not modelled: {location.pathname}
              </p>
            }
          />
        </Routes>
      </div>
    </>
  );
}

createRoot(document.getElementById("root")).render(
  <BrowserRouter useTransitions={false}>
    <FixtureApp />
  </BrowserRouter>,
);
