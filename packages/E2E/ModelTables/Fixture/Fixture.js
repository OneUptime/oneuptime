/*
 * Offline fixture for the tables: ModelTable, the BaseModelTable and Table
 * it draws, and the list pages built on them.
 *
 * Only the ModelAPI/API data boundary and the synthetic user's permission
 * snapshot are replaced; the pages, their tables (header, rows, row actions,
 * bulk bar, facet chips, footer and pagination) and the shared components
 * they draw are the production ones from this branch.
 *
 * Pages (the path picks one):
 *   /dashboard/<project>/incidents              Incidents: the list of the
 *                                                maintainer's screenshot
 *   /dashboard/<project>/alerts                 Alerts: the rows of the
 *                                                maintainer's screenshot of
 *                                                the alerts list, each
 *                                                monitor named once, in
 *                                                Affected Resources
 *   /dashboard/<project>/alerts/settings/state  Alerts > Settings > Alert
 *                                                State, a list put in order
 *                                                by dragging its rows
 *   /dashboard/<project>/monitors               Monitors
 *   /dashboard/<project>/status-pages           Status Pages
 *   /dashboard/<project>/settings/teams         Settings > Teams
 *   /dashboard/<project>/network-devices/settings/roles
 *                                                Device Roles, a list put in
 *                                                order by dragging its rows
 *   /dashboard/<project>/runbooks               Runbooks: the list of the
 *                                                maintainer's screenshot of
 *                                                the gap under a card's
 *                                                title, in the real Runbooks
 *                                                layout (its side menu and
 *                                                breadcrumbs), full width as
 *                                                the Dashboard draws it
 *   /dashboard/<project>/data-observability/checks
 *                                                Data Observability's Checks
 *                                                list, and its dbt Tests,
 *                                                in the real Data
 *                                                Observability layout
 *   /dashboard/<project>/data-observability/reconciliations
 *                                                its Reconciliations list,
 *                                                in the same layout
 *   /dashboard/<project>/card-headers           every card header shape
 *                                                (CardHeaders.js): a table's
 *                                                toolbar header, the default
 *                                                header and the stacked one
 *                                                of an overview's side column
 *   /dashboard/<project>/tables                 the gallery: every kind of
 *                                                column (?table=kinds), a
 *                                                table with many columns
 *                                                (?table=wide), a table
 *                                                drawn outside a card
 *                                                (?table=plain), and people,
 *                                                each name drawn beside a
 *                                                picture and over an email
 *                                                (?table=people), and a
 *                                                table a page draws itself:
 *                                                a monitor's network
 *                                                interfaces, in a card with
 *                                                no ⋯ (?table=handbuilt),
 *                                                and a web vital's routes,
 *                                                its last column numbers
 *                                                (?table=vitals)
 *
 * Steered by the query string:
 *   - data=rich       more incidents, monitors and status pages: labels,
 *                     owners, a private incident, several resources
 *   - data=long       long titles, names and resources with nowhere to break,
 *                     and who created each incident, alert, monitor and
 *                     status page, for whoever switches that column on
 *   - data=empty      every list is empty
 *   - data=labels     the Monitors list of OneUptime issues #5187 and #5183:
 *                     monitors labelled the way that customer numbers their
 *                     labels ("1.Category=Application", "2.SubCategory=
 *                     Website", ... "10.Owner=..."), each monitor's handed
 *                     over in a scrambled order, one label longer than a
 *                     column may grow, five labels on one monitor
 *   - data=creators   the Monitors list of OneUptime issue #22020: a
 *                     monitor for each way a record is created - by a
 *                     person, someone who has left the project since, an
 *                     API key, a workflow, an MCP client for a person,
 *                     OneUptime itself, and one from before that was kept
 *   - names=long      with data=creators: long names for a monitor and for
 *                     who created it, and labels and owners beside them
 *   - states=certificates  the project of OneUptime issue #13775: the steps
 *                     of a certificate's renewal are alert states between
 *                     Acknowledged and Resolved, for the alerts labelled
 *                     "certificate" alone, which two more alerts are
 *   - rows=<n>        n more rows on every list (pagination, a long page)
 *   - role=viewer     a member who may read but not create, edit or delete
 *   - role=none       a member whose teams grant nothing beyond what every
 *                     member holds (Project User: teams, labels, member
 *                     profiles), so the Incidents, Alerts, Monitors and
 *                     Status Pages lists deny every column
 *   - delay=<ms>      each list read takes this long (40 ms otherwise), to
 *                     see the tables while they load
 *   - ownersDelay=<ms> each read of a list's owners (an ...OwnerUser or
 *                     ...OwnerTeam table) takes this long more: the rows
 *                     drawn while their owners are on the way
 *   - fail=<table>    every read of that table fails (Incident, Monitor,
 *                     ... or all), as a server that cannot be reached does
 *   - lang=de|ja|fa   the Dashboard's German, Japanese or Persian words
 *   - theme=dark      (read by server.js) the Dashboard's dark mode
 *
 * The live connection the Dashboard keeps open (Index.tsx), which a list of
 * incidents or alerts joins to keep itself current (ModelTable/UseLiveRows),
 * is a fake one the suite speaks for: `window.__fixture.liveSubscriptions`
 * lists what the lists listen for, `window.__fixture.announce(table,
 * eventType, id)` is the server announcing a created, changed or deleted
 * record (by its id: a created record's new row is tinted for a moment),
 * and `window.__fixture.declareIncident(title)` /
 * `window.__fixture.raiseAlert(title)` add one to the server's rows first
 * and return its id.
 *
 * Every list read is recorded on `window.__fixture.listRequests`, every
 * write on `window.__fixture.updates`, every row moved in its list (a
 * drop: POST <list>/:id/move) on `window.__fixture.moves`, every record
 * created (a row's state move, a new owner) on `window.__fixture.creates`,
 * every delete on `window.__fixture.deletes`, every navigation on
 * `window.__fixture.navigations`, every read of what still uses a record (a
 * row's Delete and Archive, answered as nothing) on
 * `window.__fixture.usedByReads`, and every read of a table this fixture
 * does not model on `window.__fixture.unmodelled` (the suite fails on any).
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
import IncidentsPage from "../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Incidents";
import AlertsPage from "../../../App/FeatureSet/Dashboard/src/Pages/Alerts/Alerts";
import AlertStatesPage from "../../../App/FeatureSet/Dashboard/src/Pages/Alerts/Settings/AlertState";
import MonitorsPage from "../../../App/FeatureSet/Dashboard/src/Pages/Monitor/Monitors";
import StatusPagesPage from "../../../App/FeatureSet/Dashboard/src/Pages/StatusPages/StatusPages";
import TeamsPage from "../../../App/FeatureSet/Dashboard/src/Pages/Teams/Index";
import DeviceRolesPage from "../../../App/FeatureSet/Dashboard/src/Pages/NetworkDevice/Settings/DeviceRoles";
import RunbooksLayout from "../../../App/FeatureSet/Dashboard/src/Pages/Runbook/Layout";
import RunbooksPage from "../../../App/FeatureSet/Dashboard/src/Pages/Runbook/Runbooks";
import DataObservabilityLayout from "../../../App/FeatureSet/Dashboard/src/Pages/DataObservability/Layout";
import DataObservabilityChecksPage from "../../../App/FeatureSet/Dashboard/src/Pages/DataObservability/Checks";
import DataObservabilityReconciliationsPage from "../../../App/FeatureSet/Dashboard/src/Pages/DataObservability/Reconciliations";
import CardHeadersPage from "./CardHeaders";
import SnmpInterfacesView from "../../../App/FeatureSet/Dashboard/src/Components/Monitor/SummaryView/SnmpInterfacesView";
import WebVitalRouteBreakdownCard from "../../../App/FeatureSet/Dashboard/src/Components/TelemetryResource/WebVitalRouteBreakdownCard";
import Card from "Common/UI/Components/Card/Card";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import FieldType from "Common/UI/Components/Types/FieldType";
import Pill from "Common/UI/Components/Pill/Pill";
import ExplainedPill from "Common/UI/Components/Pill/ExplainedPill";
import { Yellow } from "Common/Types/BrandColors";
import LabelsElement from "Common/UI/Components/Label/Labels";
import UserElement from "../../../App/FeatureSet/Dashboard/src/Components/User/User";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import IncidentSeverity from "Common/Models/DatabaseModels/IncidentSeverity";
import IncidentOwnerUser from "Common/Models/DatabaseModels/IncidentOwnerUser";
import IncidentOwnerTeam from "Common/Models/DatabaseModels/IncidentOwnerTeam";
import IncidentStateTimeline from "Common/Models/DatabaseModels/IncidentStateTimeline";
import Alert from "Common/Models/DatabaseModels/Alert";
import AlertState from "Common/Models/DatabaseModels/AlertState";
import AlertSeverity from "Common/Models/DatabaseModels/AlertSeverity";
import AlertStateTimeline from "Common/Models/DatabaseModels/AlertStateTimeline";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import MonitorOwnerUser from "Common/Models/DatabaseModels/MonitorOwnerUser";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import StatusPageOwnerUser from "Common/Models/DatabaseModels/StatusPageOwnerUser";
import Team from "Common/Models/DatabaseModels/Team";
import Label from "Common/Models/DatabaseModels/Label";
import UserModel from "Common/Models/DatabaseModels/User";
import TeamMember from "Common/Models/DatabaseModels/TeamMember";
import ApiKey from "Common/Models/DatabaseModels/ApiKey";
import Workflow from "Common/Models/DatabaseModels/Workflow";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import DatabaseServer from "Common/Models/DatabaseModels/DatabaseServer";
import Service from "Common/Models/DatabaseModels/Service";
import NetworkDeviceRole from "Common/Models/DatabaseModels/NetworkDeviceRole";
import Runbook from "Common/Models/DatabaseModels/Runbook";
import DataCheck from "Common/Models/DatabaseModels/DataCheck";
import DataReconciliation from "Common/Models/DatabaseModels/DataReconciliation";
import DataAsset from "Common/Models/DatabaseModels/DataAsset";
import {
  DataCheckAlertCondition,
  DataCheckRunStatus,
  DataCheckType,
} from "Common/Types/DataObservability/DataCheckType";
import {
  DataReconciliationMeasure,
  DataReconciliationStatus,
  DataReconciliationToleranceType,
} from "Common/Types/DataObservability/DataReconciliation";
import { DataCheckHealth } from "Common/Types/DataObservability/DataObservabilityAttention";
import { DATA_OBSERVABILITY_API_ROUTES } from "Common/Types/DataObservability/DataObservabilityApiTypes";
import {
  getUsedByRelations,
  isUsedByRecordKind,
} from "Common/Types/UsedBy/UsedBy";
import {
  SharedNameKind,
  getSharedNamesRoute,
} from "Common/Types/Database/SharedNames";
import { getNameKey } from "Common/Types/Database/UniqueName";
import { getListOrderMoveChanges } from "Common/Utils/ListOrder";
import Color from "Common/Types/Color";
import Email from "Common/Types/Email";
import Name from "Common/Types/Name";
import ObjectID from "Common/Types/ObjectID";
import RecordActorType from "Common/Types/Database/RecordActor";
import Permission from "Common/Types/Permission";
import MonitorType from "Common/Types/Monitor/MonitorType";
import { MONITOR_LIST_TELEMETRY_PATH } from "Common/Types/Monitor/MonitorListTelemetry";
import FilterGroups, {
  FilterGroupsMatch,
} from "Common/Types/BaseDatabase/FilterGroups";
import Includes from "Common/Types/BaseDatabase/Includes";
import IncludesNone from "Common/Types/BaseDatabase/IncludesNone";
import IncludesNoneOrNull from "Common/Types/BaseDatabase/IncludesNoneOrNull";
import MultiSearch from "Common/Types/BaseDatabase/MultiSearch";
import Search from "Common/Types/BaseDatabase/Search";
import NotEqual from "Common/Types/BaseDatabase/NotEqual";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { sortLabels } from "Common/Utils/LabelOrder";
import { FormType } from "Common/UI/Components/Forms/ModelForm";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import API from "Common/UI/Utils/API/API";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import Project from "Common/Models/DatabaseModels/Project";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Realtime from "Common/UI/Utils/Realtime";
import UserUtil from "Common/UI/Utils/User";
import PermissionUtil from "Common/UI/Utils/Permission";
import EN from "../../../App/FeatureSet/Dashboard/src/Locales/en.json";
import { localeResources } from "../../SuiteHelpers/FixtureLocales";
import { answerSharedNames } from "../../SuiteHelpers/SharedNameAnswers";
import { countByGroupOf } from "../../SuiteHelpers/CountByGroupAnswers";

const PROJECT_ID = "10000000-0000-4000-8000-000000000001";
const USER_ID = "80000000-0000-4000-8000-000000000001";

const params = new URLSearchParams(window.location.search);
const dataKind = params.get("data") || "normal";
const isRich = dataKind === "rich" || dataKind === "long";
const isLong = dataKind === "long";
const isEmpty = dataKind === "empty";
const isNumberedLabels = dataKind === "labels";
const isCreators = dataKind === "creators";
const isLongNamed = isCreators && params.get("names") === "long";
/*
 * ?services=1: the first alert is linked to a service as well as the cluster
 * (exercising AffectedResourcesCell's +N popover), and the second to that
 * service alone (exercising a service's colour mark aligned down the column
 * beside the others' icons, #6740 / #13644).
 */
const isWithService = params.get("services") === "1";
// ?states=certificates: alert states for one label alone (#13775).
const isWithCertificates = params.get("states") === "certificates";
const extraRows = Math.max(0, Number(params.get("rows") || 0));
/*
 * A list drawn across the window, as the Dashboard draws it: with room for
 * every value whole on a window wide enough, where the gallery's column
 * (1500px) has it give way.
 */
const isAsWideAsTheWindow = params.get("wide") === "1";
const role = params.get("role") || "owner";
const delay = Number(params.get("delay") || 40);
const ownersDelay = Number(params.get("ownersDelay") || 0);
const failingTable = params.get("fail") || "";
const galleryTable = params.get("table") || "kinds";
const language = ["de", "ja", "fa"].includes(params.get("lang"))
  ? params.get("lang")
  : "en";

window.__fixture = {
  listRequests: [],
  countRequests: [],
  itemRequests: [],
  updates: [],
  moves: [],
  creates: [],
  deletes: [],
  navigations: [],
  usedByReads: [],
  unmodelled: [],
};

function waitFor(ms) {
  return new Promise((resolve) => {
    setTimeout(resolve, ms);
  });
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

function uuid(prefix, index) {
  return `${prefix}-0000-4000-8000-${String(index).padStart(12, "0")}`;
}

function withProject(record) {
  record.projectId = new ObjectID(PROJECT_ID);
  return record;
}

// ---------------------------------------------------------------- labels

function label(index, name, color) {
  const record = withProject(new Label());
  record._id = uuid("21000000", index);
  record.name = name;
  record.color = new Color(color);
  return record;
}

/*
 * The labels of OneUptime issues #5187 and #5183 (data=labels): numbered
 * the way that customer numbers theirs, a key and a value in each. In the
 * order a label's ids put them, which is no order a person reads.
 */
const NUMBERED_LABELS = {
  businessSystem: label(11, "4.Business System=Customer Mobile App", "#ef4444"),
  subCategory: label(12, "2.SubCategory=Website", "#64748b"),
  owner: label(13, "10.Owner=Loyalty Platform Team", "#0ea5e9"),
  item: label(14, "3.Item=Connectivity", "#64748b"),
  category: label(15, "1.Category=Application", "#6366f1"),
  claude: label(16, "Claude", "#0ea5e9"),
  escalation: label(
    17,
    "5.Escalation=Loyalty Platform Engineering, Customer Mobile App Integrations",
    "#f59e0b",
  ),
};

const CERTIFICATE_LABEL = label(6, "certificate", "#0d9488");

const LABELS = [
  label(1, "Production", "#ef4444"),
  label(2, "Payments", "#6366f1"),
  label(3, "EU West", "#10b981"),
  label(4, "Customer facing", "#f59e0b"),
  label(5, "Database", "#0ea5e9"),
  ...(isWithCertificates ? [CERTIFICATE_LABEL] : []),
  ...(isNumberedLabels ? Object.values(NUMBERED_LABELS) : []),
];

// ---------------------------------------------------------------- people

function user(index, name, email) {
  const record = new UserModel();
  record._id = uuid("81000000", index);
  record.name = new Name(name);
  record.email = new Email(email);
  return record;
}

const PEOPLE = [
  user(1, "Ada Lovelace", "ada@acme-commerce.example"),
  user(2, "Grace Hopper", "grace@acme-commerce.example"),
  user(3, "Alan Turing", "alan@acme-commerce.example"),
  // A name longer than its column's 20rem, for the people gallery.
  ...(isLong || isLongNamed
    ? [
        user(
          4,
          "Maximiliana Alexandrina Featherstonehaugh-Cholmondeley of the Platform Reliability Guild",
          "maximiliana@acme-commerce.example",
        ),
      ]
    : []),
];

// Created a monitor, and has left the project since (data=creators).
const FORMER_MEMBER = user(
  9,
  "Katherine Johnson",
  "katherine@acme-commerce.example",
);

/*
 * The project's memberships, which every people picker, and a chip that
 * picks a person (ProjectUserFacetOptions), finds its people by: one for
 * each team a person is in.
 */
const TEAM_MEMBERS = PEOPLE.flatMap((person, index) => {
  return (index === 0 ? [1, 3] : [3]).map((teamIndex) => {
    const record = withProject(new TeamMember());
    record._id = uuid("51000000", index * 10 + teamIndex);
    record.teamId = new ObjectID(uuid("50000000", teamIndex));
    record.userId = new ObjectID(person._id);
    record.user = person;
    record.hasAcceptedInvitation = true;
    return record;
  });
});

function team(index, name, description, isTeamDeleteable) {
  const record = withProject(new Team());
  record._id = uuid("50000000", index);
  record.name = name;
  record.description = description;
  record.isTeamDeleteable = isTeamDeleteable;
  record.isPermissionsEditable = isTeamDeleteable;
  return record;
}

/*
 * Who acknowledged a record, and since when, as the server keeps it on the
 * record (#21627): a person, or what acknowledged it that is none.
 */
function acknowledge(record, by) {
  if (!by) {
    return;
  }
  record.acknowledgedAt = new Date(by.at);
  record.acknowledgedByActorType = by.type || RecordActorType.User;
  if (by.person) {
    record.acknowledgedByUser = by.person;
    record.acknowledgedByUserId = new ObjectID(by.person._id);
  }
}

const TEAMS = isEmpty
  ? []
  : [
      team(1, "Owners", "Owners of this project.", false),
      team(2, "Admin", "Admins of this project.", false),
      team(3, "Members", "Members of this project.", true),
      team(4, "Platform On-Call", "Who is paged for the platform.", true),
    ];

// ------------------------------------------------------------- incidents

function incidentState(index, name, color, flags) {
  const record = withProject(new IncidentState());
  record._id = uuid("41000000", index);
  record.name = name;
  record.color = new Color(color);
  record.order = index;
  record.isCreatedState = Boolean(flags && flags.created);
  record.isAcknowledgedState = Boolean(flags && flags.acknowledged);
  record.isResolvedState = Boolean(flags && flags.resolved);
  return record;
}

const IDENTIFIED = incidentState(1, "Identified", "#ef4444", {
  created: true,
});
const ACKNOWLEDGED = incidentState(2, "Acknowledged", "#f59e0b", {
  acknowledged: true,
});
const RESOLVED = incidentState(3, "Resolved", "#10b981", { resolved: true });

function incidentSeverity(index, name, color) {
  const record = withProject(new IncidentSeverity());
  record._id = uuid("43000000", index);
  record.name = name;
  record.color = new Color(color);
  record.order = index;
  return record;
}

const CRITICAL = incidentSeverity(1, "Critical Incident", "#dc2626");
const MAJOR = incidentSeverity(2, "Major Incident", "#ea580c");
const MINOR = incidentSeverity(3, "Minor Incident", "#ca8a04");

function monitorStatus(index, name, color) {
  const record = withProject(new MonitorStatus());
  record._id = uuid("61000000", index);
  record.name = name;
  record.color = new Color(color);
  record.order = index;
  return record;
}

const OPERATIONAL = monitorStatus(1, "Operational", "#10b981");
const DEGRADED = monitorStatus(2, "Degraded", "#f59e0b");
const OFFLINE = monitorStatus(3, "Offline", "#ef4444");

function monitor(index, name, description, monitorType, status, extra) {
  const record = withProject(new Monitor());
  record._id = uuid("60000000", index);
  record.name = name;
  record.description = description;
  record.monitorType = monitorType;
  record.currentMonitorStatus = status;
  record.currentMonitorStatusId = new ObjectID(status._id);
  record.labels = (extra && extra.labels) || [];
  record.isArchived = false;
  record.disableActiveMonitoring = false;
  record.createdAt = new Date("2026-09-01T10:00:00.000Z");
  return record;
}

const SATURATION_MONITOR = monitor(
  1,
  isLong
    ? "oneuptime-test - API Server Request Saturation across every replica of the public gateway in eu-west-1 and us-east-2"
    : "oneuptime-test - API Server Request Saturation",
  "Requests in flight on the API servers",
  MonitorType.API,
  DEGRADED,
);

/*
 * data=labels: each monitor's labels handed over in a scrambled order, as
 * the database joins them, for the list to put in order.
 */
const NUMBERED_LABEL_MONITORS = [
  monitor(
    1,
    "Claude usage ingest",
    "Token usage from the assistant",
    MonitorType.API,
    OPERATIONAL,
    { labels: [NUMBERED_LABELS.claude] },
  ),
  monitor(
    2,
    "Loyalty web service dependency",
    "The loyalty service's own dependencies",
    MonitorType.API,
    OPERATIONAL,
    {
      labels: [
        NUMBERED_LABELS.item,
        NUMBERED_LABELS.subCategory,
        NUMBERED_LABELS.businessSystem,
        NUMBERED_LABELS.category,
      ],
    },
  ),
  monitor(
    3,
    "Loyalty web service",
    "The service itself",
    MonitorType.Website,
    OPERATIONAL,
    {
      /*
       * The label longer than a column may grow, on a row the gallery
       * copies too (its third), so a phone's card shows it.
       */
      labels: [
        NUMBERED_LABELS.escalation,
        NUMBERED_LABELS.businessSystem,
        NUMBERED_LABELS.item,
      ],
    },
  ),
  monitor(
    4,
    "Assign loyalty card",
    "Card assignment calls",
    MonitorType.API,
    DEGRADED,
    {
      labels: [
        NUMBERED_LABELS.owner,
        NUMBERED_LABELS.businessSystem,
        NUMBERED_LABELS.item,
        NUMBERED_LABELS.subCategory,
        NUMBERED_LABELS.category,
      ],
    },
  ),
  monitor(
    5,
    "Coupons lookup",
    "Coupon calls from the mobile app",
    MonitorType.API,
    OPERATIONAL,
    {
      labels: [NUMBERED_LABELS.escalation, NUMBERED_LABELS.subCategory],
    },
  ),
  monitor(
    6,
    "App insights errors",
    "Errors the app reports",
    MonitorType.API,
    OFFLINE,
  ),
];

/*
 * data=creators: who created a monitor, as the server keeps it - the person,
 * and what created it, with the key's or the workflow's id.
 */
const TERRAFORM = withProject(new ApiKey());
TERRAFORM._id = uuid("52000000", 1);
TERRAFORM.name = isLongNamed
  ? "terraform-production-eu-west-1-platform-reliability-guild"
  : "Terraform";

const ONBOARDING = withProject(new Workflow());
ONBOARDING._id = uuid("53000000", 1);
ONBOARDING.name = isLongNamed
  ? "Customer onboarding for every retail tenant of the partner programme"
  : "Customer onboarding";

function createdBy(record, createdAt, type, creator) {
  record.createdAt = new Date(createdAt);
  record.createdByActorType = type;
  if (creator instanceof UserModel) {
    record.createdByUser = creator;
    record.createdByUserId = new ObjectID(creator._id);
  } else if (creator) {
    record.createdByActorId = new ObjectID(creator._id);
  }
  return record;
}

const CREATOR_MONITORS = [
  createdBy(
    monitor(
      1,
      isLongNamed
        ? "Checkout API - request saturation across every replica of the public gateway in eu-west-1 and us-east-2"
        : "Checkout API",
      "The payment path",
      MonitorType.API,
      DEGRADED,
      { labels: isLongNamed ? LABELS.slice(0, 5) : [] },
    ),
    "2026-10-14T09:12:00.000Z",
    RecordActorType.User,
    PEOPLE[isLongNamed ? 3 : 0],
  ),
  createdBy(
    monitor(
      2,
      "Marketing Website",
      "www, from three regions",
      MonitorType.Website,
      OPERATIONAL,
    ),
    "2026-10-12T15:40:00.000Z",
    RecordActorType.User,
    PEOPLE[1],
  ),
  createdBy(
    monitor(
      3,
      "Primary Database Ping",
      "The writer's address",
      MonitorType.Ping,
      OPERATIONAL,
    ),
    "2026-10-09T07:05:00.000Z",
    RecordActorType.ApiKey,
    TERRAFORM,
  ),
  createdBy(
    monitor(
      4,
      "Acme Retail status API",
      "Added for a new customer",
      MonitorType.API,
      OPERATIONAL,
    ),
    "2026-10-08T11:30:00.000Z",
    RecordActorType.Workflow,
    ONBOARDING,
  ),
  createdBy(
    monitor(
      5,
      "Orders queue depth",
      "Messages waiting",
      MonitorType.API,
      OPERATIONAL,
    ),
    "2026-10-06T16:22:00.000Z",
    RecordActorType.McpClient,
    PEOPLE[0],
  ),
  createdBy(
    monitor(
      6,
      "prod-web-01 is reporting",
      "Added when the host was found",
      MonitorType.Server,
      OPERATIONAL,
    ),
    "2026-10-02T03:14:00.000Z",
    RecordActorType.System,
  ),
  createdBy(
    monitor(
      7,
      "Payments webhook",
      "Callbacks from the provider",
      MonitorType.API,
      OFFLINE,
    ),
    "2026-09-21T13:48:00.000Z",
    RecordActorType.User,
    FORMER_MEMBER,
  ),
  createdBy(
    monitor(
      8,
      "Legacy status page",
      "From before creators were kept",
      MonitorType.Website,
      OPERATIONAL,
    ),
    "2025-03-04T10:00:00.000Z",
    null,
  ),
];

const MONITORS = isEmpty
  ? []
  : isCreators
    ? CREATOR_MONITORS
    : isNumberedLabels
      ? NUMBERED_LABEL_MONITORS
      : [
          SATURATION_MONITOR,
          monitor(
            2,
            "Checkout API",
            "The payment path customers use",
            MonitorType.API,
            OPERATIONAL,
            { labels: isRich ? [LABELS[0], LABELS[1]] : [] },
          ),
          monitor(
            3,
            "Marketing Website",
            "www, from three regions",
            MonitorType.Website,
            OPERATIONAL,
            { labels: isRich ? [LABELS[3]] : [] },
          ),
          monitor(
            4,
            "Primary Database Ping",
            "The writer's address",
            MonitorType.Ping,
            isRich ? OFFLINE : OPERATIONAL,
            {
              labels: isRich
                ? [LABELS[0], LABELS[2], LABELS[3], LABELS[4]]
                : [],
            },
          ),
        ];

function kubernetesCluster(index, name) {
  const record = withProject(new KubernetesCluster());
  record._id = uuid("62000000", index);
  record.name = name;
  return record;
}

function databaseServer(index, name) {
  const record = withProject(new DatabaseServer());
  record._id = uuid("63000000", index);
  record.name = name;
  return record;
}

const CLICKHOUSE = databaseServer(1, "ClickHouse default/oneuptime-clickhouse");
const VALKEY = databaseServer(
  2,
  "Redis oneuptime-valkey-master.default.svc.cluster.local:6857",
);
const TEST_CLUSTER = kubernetesCluster(1, "oneuptime-test");

function service(index, name, color) {
  const record = withProject(new Service());
  record._id = uuid("64000000", index);
  record.name = name;
  record.serviceColor = new Color(color);
  return record;
}

const CHECKOUT_SERVICE = service(1, "checkout-api", "#6366f1");

function incident(index, data) {
  const record = withProject(new Incident());
  record._id = uuid("40000000", index);
  record.incidentNumber = index;
  record.incidentNumberWithPrefix = `INC-${index}`;
  record.title = data.title;
  record.description = data.description || "";
  record.currentIncidentState = data.state;
  record.currentIncidentStateId = new ObjectID(data.state._id);
  record.incidentSeverity = data.severity;
  record.incidentSeverityId = new ObjectID(data.severity._id);
  record.monitors = data.monitors || [];
  record.kubernetesClusters = data.kubernetesClusters || [];
  record.databaseServers = data.databaseServers || [];
  record.hosts = [];
  record.dockerHosts = [];
  record.podmanHosts = [];
  record.proxmoxClusters = [];
  record.vmwareVCenters = [];
  record.cephClusters = [];
  record.storageArrays = [];
  record.dockerSwarmClusters = [];
  record.iotFleets = [];
  record.services = [];
  record.serviceLevelObjectives = [];
  record.labels = data.labels || [];
  record.declaredAt = new Date(data.declaredAt);
  record.createdAt = new Date(data.declaredAt);
  record.isPrivate = Boolean(data.isPrivate);
  acknowledge(record, data.acknowledgedBy);
  return record;
}

// The two incidents of the maintainer's screenshot.
const INCIDENTS = isEmpty
  ? []
  : [
      incident(2, {
        title: isLong
          ? "Checkout requests time out for customers in every EU region while the payments gateway retries callbacks against the primary database"
          : "ghfghgf",
        state: IDENTIFIED,
        severity: CRITICAL,
        monitors: [SATURATION_MONITOR],
        databaseServers: [CLICKHOUSE],
        declaredAt: "2026-10-05T06:04:00.000Z",
        labels: isRich ? [LABELS[0], LABELS[1], LABELS[2]] : [],
      }),
      incident(1, {
        title: "sdfdsf",
        state: IDENTIFIED,
        severity: MAJOR,
        monitors: [SATURATION_MONITOR],
        kubernetesClusters: [TEST_CLUSTER],
        databaseServers: [VALKEY],
        declaredAt: "2026-10-05T05:26:00.000Z",
      }),
    ];

if (isRich) {
  INCIDENTS.unshift(
    incident(5, {
      title: "Checkout latency above 2 seconds",
      state: ACKNOWLEDGED,
      severity: MAJOR,
      monitors: [MONITORS[1]],
      declaredAt: "2026-10-16T09:12:00.000Z",
      labels: [LABELS[1], LABELS[3]],
      acknowledgedBy: { person: PEOPLE[1], at: "2026-10-16T09:15:00.000Z" },
    }),
    incident(4, {
      title: "Primary database unreachable from the EU West workers",
      state: RESOLVED,
      severity: CRITICAL,
      monitors: [MONITORS[3]],
      databaseServers: [VALKEY],
      declaredAt: "2026-10-12T22:40:00.000Z",
      labels: [LABELS[0], LABELS[2], LABELS[3], LABELS[4]],
      isPrivate: true,
      acknowledgedBy: { person: PEOPLE[0], at: "2026-10-12T22:43:00.000Z" },
    }),
    incident(3, {
      title: "Marketing site serves an old build",
      state: RESOLVED,
      severity: MINOR,
      monitors: [MONITORS[2]],
      declaredAt: "2026-10-08T13:05:00.000Z",
    }),
  );
}

for (let index = 0; index < extraRows; index++) {
  INCIDENTS.push(
    incident(100 + index, {
      title: `Elevated error rate on worker ${String(index + 1).padStart(2, "0")}`,
      state: index % 3 === 0 ? RESOLVED : IDENTIFIED,
      severity: index % 2 === 0 ? MINOR : MAJOR,
      monitors: [SATURATION_MONITOR],
      declaredAt: new Date(
        Date.UTC(2026, 8, 1 + (index % 28), 8, index % 60),
      ).toISOString(),
    }),
  );
  MONITORS.push(
    monitor(
      100 + index,
      `Regional health check ${String(index + 1).padStart(2, "0")}`,
      "One region's endpoint",
      MonitorType.Website,
      index % 4 === 0 ? DEGRADED : OPERATIONAL,
    ),
  );
}

// The resolved incidents' timelines, for their Duration column.
const INCIDENT_TIMELINE = INCIDENTS.filter((record) => {
  return idOf(record.currentIncidentState) === idOf(RESOLVED);
}).map((record, index) => {
  const row = withProject(new IncidentStateTimeline());
  row._id = uuid("42000000", index + 1);
  row.incidentId = new ObjectID(record._id);
  row.incidentStateId = new ObjectID(RESOLVED._id);
  row.incidentState = RESOLVED;
  row.startsAt = new Date(record.declaredAt.getTime() + 95 * 60 * 1000);
  return row;
});

// ---------------------------------------------------------------- alerts

// Described as a new project's states are (ou-domain-core's project_defaults).
function alertState(index, name, description, color, flags) {
  const record = withProject(new AlertState());
  record._id = uuid("45000000", index);
  record.name = name;
  record.description = description;
  record.color = new Color(color);
  record.order = index;
  record.isCreatedState = Boolean(flags && flags.created);
  record.isAcknowledgedState = Boolean(flags && flags.acknowledged);
  record.isResolvedState = Boolean(flags && flags.resolved);
  record.onlyForLabels = [];
  return record;
}

const ALERT_CREATED = alertState(
  1,
  "Created",
  "When an alert is created, it belongs to this state",
  "#ef4444",
  { created: true },
);
const ALERT_ACKNOWLEDGED = alertState(
  2,
  "Acknowledged",
  "When an alert is acknowledged, it belongs to this state.",
  "#f59e0b",
  { acknowledged: true },
);
const ALERT_RESOLVED = alertState(
  3,
  "Resolved",
  "When an alert is resolved, it belongs to this state.",
  "#10b981",
  { resolved: true },
);

/*
 * The steps of a certificate's renewal (?states=certificates), each offered
 * on the alerts labelled "certificate" alone; the states above are for every
 * alert, as the built-in ones always are. Resolved stays the last.
 */
const CERTIFICATE_STATES = isWithCertificates
  ? [
      [
        "CSR sent to customer",
        "The customer has our signing request and orders the certificate.",
        "#8b5cf6",
      ],
      [
        "Certificate received",
        "The new certificate is here and waits for its change window.",
        "#3b82f6",
      ],
      [
        "Certificate deployed",
        "It is on the load balancers; the monitor checks it next.",
        "#14b8a6",
      ],
    ].map(([name, description, color], index) => {
      const record = alertState(4 + index, name, description, color);
      record.order = 3 + index;
      record.onlyForLabels = [CERTIFICATE_LABEL];
      return record;
    })
  : [];
ALERT_RESOLVED.order = 3 + CERTIFICATE_STATES.length;

function alertSeverity(index, name, color) {
  const record = withProject(new AlertSeverity());
  record._id = uuid("46000000", index);
  record.name = name;
  record.color = new Color(color);
  record.order = index;
  return record;
}

const HIGH_ALERT = alertSeverity(1, "High", "#dc2626");
const LOW_ALERT = alertSeverity(2, "Low", "#ca8a04");

/*
 * A standalone endpoint monitor with no linked infrastructure or service:
 * an alert raised on it falls back to naming the monitor in Affected
 * Resources (#13644). With data=long it is named as an imported rule is:
 * one word with nowhere to break.
 */
const STANDALONE_ALERT_MONITOR = monitor(
  15,
  isLong
    ? "public-gateway - CheckoutApiLatencyThresholdBreachedAcrossAllEdgeRegionsInEuWest1"
    : "public-gateway - Checkout API Latency Elevated",
  "A standalone API monitor with no linked infrastructure",
  MonitorType.API,
  DEGRADED,
);

/*
 * The monitors the screenshot's alerts were raised on, four watching the
 * oneuptime-test cluster plus one standalone API monitor. Listed among the
 * project's monitors on this page only, so the Monitor chip offers them and
 * the Monitors page keeps its rows.
 */
const ALERT_MONITORS = [
  ...[
    isLong
      ? "oneuptime-test - KubeNodeMemoryUtilizationHighOnGeneralPurposePoolNodesInEuWest1"
      : "oneuptime-test - High Node Memory Utilization",
    "oneuptime-test - Pod CPU Saturating Containers",
    "oneuptime-test - Pod Stuck in Pending",
    "oneuptime-test - HPA Saturated at Max Replicas",
  ].map((name, index) => {
    return monitor(
      11 + index,
      name,
      "A Kubernetes metric of the oneuptime-test cluster",
      MonitorType.Kubernetes,
      DEGRADED,
    );
  }),
  STANDALONE_ALERT_MONITOR,
];

function alertRecord(index, data) {
  const record = withProject(new Alert());
  record._id = uuid("44000000", index);
  record.alertNumber = index;
  record.alertNumberWithPrefix = `ALT-${index}`;
  record.title = data.title;
  record.description = "";
  record.currentAlertState = data.state;
  record.currentAlertStateId = new ObjectID(data.state._id);
  record.alertSeverity = data.severity;
  record.alertSeverityId = new ObjectID(data.severity._id);
  if (data.monitor) {
    record.monitor = data.monitor;
    record.monitorId = new ObjectID(data.monitor._id);
  }
  record.kubernetesClusters = data.kubernetesClusters || [];
  record.databaseServers = data.databaseServers || [];
  record.hosts = [];
  record.dockerHosts = [];
  record.podmanHosts = [];
  record.proxmoxClusters = [];
  record.vmwareVCenters = [];
  record.cephClusters = [];
  record.storageArrays = [];
  record.dockerSwarmClusters = [];
  record.iotFleets = [];
  record.services = data.services || [];
  record.serviceLevelObjectives = [];
  record.labels = data.labels || [];
  record.createdAt = new Date(data.createdAt);
  record.isPrivate = false;
  acknowledge(record, data.acknowledgedBy);
  return record;
}

/*
 * The rows of the maintainer's screenshot: four alerts raised on monitors of
 * the oneuptime-test cluster and linked to the cluster too (with ?services=1
 * the first is linked to a service as well, exercising the +N popover, and
 * the second to that service alone, so its colour aligns down the column
 * beside the others' icons). Then an alert created by hand about a database,
 * one linked to nothing, and one raised on a standalone API monitor with no
 * linked resources (exercising the monitor fallback, #13644).
 */
const ALERTS = isEmpty
  ? []
  : [
      ...(isWithCertificates
        ? [
            alertRecord(12, {
              title: "Certificate of pay.acme-commerce.example ends in 21 days",
              state: ALERT_ACKNOWLEDGED,
              severity: LOW_ALERT,
              labels: [CERTIFICATE_LABEL],
              createdAt: "2026-10-16T05:32:00.000Z",
            }),
            alertRecord(11, {
              title:
                "Certificate of shop.acme-commerce.example ends in 14 days",
              state: CERTIFICATE_STATES[0],
              severity: LOW_ALERT,
              labels: [CERTIFICATE_LABEL, LABELS[0]],
              createdAt: "2026-10-16T05:31:00.000Z",
            }),
          ]
        : []),
      alertRecord(10, {
        title: "High Node Memory Utilization",
        state: ALERT_CREATED,
        severity: HIGH_ALERT,
        monitor: ALERT_MONITORS[0],
        kubernetesClusters: [TEST_CLUSTER],
        services: isWithService ? [CHECKOUT_SERVICE] : [],
        createdAt: "2026-10-16T05:20:00.000Z",
      }),
      alertRecord(9, {
        title: "Pod CPU Saturating Containers",
        state: ALERT_CREATED,
        severity: HIGH_ALERT,
        monitor: ALERT_MONITORS[1],
        kubernetesClusters: isWithService ? [] : [TEST_CLUSTER],
        services: isWithService ? [CHECKOUT_SERVICE] : [],
        createdAt: "2026-10-16T04:55:00.000Z",
      }),
      alertRecord(8, {
        title: "Pod Stuck in Pending",
        state: ALERT_ACKNOWLEDGED,
        severity: LOW_ALERT,
        monitor: ALERT_MONITORS[2],
        kubernetesClusters: [TEST_CLUSTER],
        createdAt: "2026-10-16T03:10:00.000Z",
        acknowledgedBy: {
          person: PEOPLE[isLong ? 3 : 1],
          at: "2026-10-16T03:14:00.000Z",
        },
      }),
      alertRecord(7, {
        title: "HPA Saturated at Max Replicas",
        state: ALERT_RESOLVED,
        severity: LOW_ALERT,
        monitor: ALERT_MONITORS[3],
        kubernetesClusters: [TEST_CLUSTER],
        createdAt: "2026-10-15T22:40:00.000Z",
        acknowledgedBy: { person: PEOPLE[0], at: "2026-10-15T22:52:00.000Z" },
      }),
      alertRecord(6, {
        title: "ClickHouse disk filling up",
        state: ALERT_CREATED,
        severity: LOW_ALERT,
        databaseServers: [CLICKHOUSE],
        createdAt: "2026-10-15T18:05:00.000Z",
      }),
      alertRecord(5, {
        title: "Check the on-call handover notes",
        state: ALERT_ACKNOWLEDGED,
        severity: LOW_ALERT,
        createdAt: "2026-10-15T09:30:00.000Z",
        // By a script, with one of the project's API keys.
        acknowledgedBy: {
          type: RecordActorType.ApiKey,
          at: "2026-10-15T09:31:00.000Z",
        },
      }),
      alertRecord(4, {
        title: "Checkout API latency above 1500ms",
        state: ALERT_CREATED,
        severity: HIGH_ALERT,
        monitor: STANDALONE_ALERT_MONITOR,
        createdAt: "2026-10-15T08:15:00.000Z",
      }),
    ];

// The resolved alerts' timelines, for their Duration column.
const ALERT_TIMELINE = ALERTS.filter((record) => {
  return idOf(record.currentAlertState) === idOf(ALERT_RESOLVED);
}).map((record, index) => {
  const row = withProject(new AlertStateTimeline());
  row._id = uuid("47000000", index + 1);
  row.alertId = new ObjectID(record._id);
  row.alertStateId = new ObjectID(ALERT_RESOLVED._id);
  row.alertState = ALERT_RESOLVED;
  row.startsAt = new Date(record.createdAt.getTime() + 40 * 60 * 1000);
  return row;
});

function ownerUser(ModelType, resourceIdField, index, resourceId, person) {
  const record = withProject(new ModelType());
  record._id = uuid("82000000", index);
  record[resourceIdField] = new ObjectID(resourceId);
  record.userId = new ObjectID(person._id);
  record.user = person;
  return record;
}

const INCIDENT_OWNERS = isRich
  ? [
      ownerUser(
        IncidentOwnerUser,
        "incidentId",
        1,
        uuid("40000000", 5),
        PEOPLE[0],
      ),
      ownerUser(
        IncidentOwnerUser,
        "incidentId",
        2,
        uuid("40000000", 5),
        PEOPLE[1],
      ),
      ownerUser(
        IncidentOwnerUser,
        "incidentId",
        3,
        uuid("40000000", 4),
        PEOPLE[2],
      ),
    ]
  : [];

const MONITOR_OWNERS = isRich
  ? [
      ownerUser(
        MonitorOwnerUser,
        "monitorId",
        11,
        uuid("60000000", 2),
        PEOPLE[0],
      ),
    ]
  : isLongNamed
    ? PEOPLE.slice(0, 3).map((person, index) => {
        return ownerUser(
          MonitorOwnerUser,
          "monitorId",
          21 + index,
          uuid("60000000", 1),
          person,
        );
      })
    : [];

// ----------------------------------------------------------- status pages

function statusPage(index, name, description, extra) {
  const record = withProject(new StatusPage());
  record._id = uuid("30000000", index);
  record.name = name;
  record.description = description;
  record.labels = (extra && extra.labels) || [];
  record.isArchived = false;
  record.isPublicStatusPage = true;
  return record;
}

const STATUS_PAGES = isEmpty
  ? []
  : [
      statusPage(
        1,
        "Acme Status",
        "What customers see at status.acme.example",
        {
          labels: isRich ? [LABELS[3]] : [],
        },
      ),
      statusPage(2, "Internal Platform", "For the platform team"),
      statusPage(
        3,
        isLong
          ? "Customer-Facing Status Page for EU-West Enterprise Customers, Partners and Resellers (Primary)"
          : "Partners",
        isLong
          ? "status.eu-west-1.enterprise-customers.partners-and-resellers.example.com"
          : "Resellers and partners",
      ),
    ];

const STATUS_PAGE_OWNERS = isRich
  ? [
      ownerUser(
        StatusPageOwnerUser,
        "statusPageId",
        21,
        uuid("30000000", 1),
        PEOPLE[1],
      ),
    ]
  : [];

// -------------------------------------------------------- network device roles

function deviceRole(index, name, key, shape, isCore, isWalkable) {
  const record = withProject(new NetworkDeviceRole());
  record._id = uuid("70000000", index);
  record.name = name;
  record.key = key;
  record.description = `${name}s on the network.`;
  record.topologyShape = shape;
  record.isCoreLayer = isCore;
  record.isSnmpWalkable = isWalkable;
  record.order = index;
  return record;
}

const DEVICE_ROLES = isEmpty
  ? []
  : [
      deviceRole(1, "Router", "router", "circle", true, true),
      deviceRole(2, "Firewall", "firewall", "diamond", true, true),
      deviceRole(3, "Switch", "switch", "rounded-square", false, true),
      deviceRole(4, "Wireless AP", "wireless-ap", "triangle", false, true),
      deviceRole(5, "Printer", "printer", "square", false, false),
    ];

// --------------------------------------------------------------- runbooks

function runbook(index, name, description, isEnabled) {
  const record = withProject(new Runbook());
  record._id = uuid("90000000", index);
  record.name = name;
  record.description = description;
  record.isEnabled = isEnabled;
  record.labels = [];
  return record;
}

// The one runbook of the maintainer's screenshot, and more with data=rich.
const RUNBOOKS = isEmpty
  ? []
  : [
      runbook(1, "Runbook", "Runbook", true),
      ...(isRich
        ? [
            runbook(
              2,
              "Database failover",
              "Promote the replica and point the API at it.",
              true,
            ),
            runbook(
              3,
              "Clear the CDN cache",
              "Purge every edge after a bad deploy.",
              false,
            ),
          ]
        : []),
    ];

// ---------------------------------------------------- data observability

/*
 * Data Observability's Checks and Reconciliations lists (#7534, #8345): at
 * 1280px beside the side menu the German Checks list ran past its card and
 * the Reconciliations list in English and German, Run Now covering the
 * columns before it. The checks alert when a value is unusually high, when
 * it is unusually low, or not at all, and one's alert is open; the
 * reconciliations are in step, drifted, and one whose side could not run,
 * between tables named the way a warehouse names them.
 */
function dataAsset(index, assetKey) {
  const record = withProject(new DataAsset());
  record._id = uuid("73000000", index);
  record.assetKey = assetKey;
  record.name = assetKey.split(".").pop();
  return record;
}

const ORDERS_TABLE = dataAsset(1, "analytics_prod.marts.fct_orders_daily");
const APP_ORDERS_TABLE = dataAsset(2, "app_production.public.orders");
const CUSTOMERS_TABLE = dataAsset(3, "analytics_prod.marts.dim_customers");

function dataCheck(index, data) {
  const record = withProject(new DataCheck());
  record._id = uuid("74000000", index);
  record.name = data.name;
  record.checkType = data.checkType || DataCheckType.NullPercent;
  record.columnName = data.columnName;
  record.segmentColumn = data.segmentColumn;
  record.dataAssetId = new ObjectID(data.table._id);
  record.isEnabled = true;
  record.isManagedByFile = false;
  record.lastRunStatus = data.lastRunStatus || DataCheckRunStatus.Ran;
  record.lastRunAt = new Date("2026-10-16T05:30:00.000Z");
  record.lastValue = data.lastValue;
  record.alertCondition = data.alertCondition || null;
  record.alertThreshold = null;
  // What saving a check with an alert makes for it.
  record.monitorId = data.alertCondition
    ? new ObjectID(uuid("77000000", index))
    : undefined;
  return record;
}

const DATA_CHECKS = isEmpty
  ? []
  : [
      dataCheck(1, {
        name: "customer_id is filled in as usual",
        columnName: "customer_id",
        table: ORDERS_TABLE,
        lastValue: 0.42,
        alertCondition: DataCheckAlertCondition.UnusuallyHigh,
      }),
      dataCheck(2, {
        name: "Rows per tenant",
        checkType: DataCheckType.RowCount,
        segmentColumn: "tenant_id",
        table: ORDERS_TABLE,
        lastValue: 18234,
        alertCondition: DataCheckAlertCondition.UnusuallyLow,
      }),
      dataCheck(3, {
        name: "status takes its usual values",
        checkType: DataCheckType.DistinctCount,
        columnName: "status",
        table: ORDERS_TABLE,
        lastValue: 6,
      }),
      dataCheck(4, {
        name: "email looks like an email address",
        checkType: DataCheckType.FormatMismatchPercent,
        columnName: "email",
        table: CUSTOMERS_TABLE,
        lastValue: 3.75,
        alertCondition: DataCheckAlertCondition.UnusuallyHigh,
      }),
    ];

/*
 * What Data Observability's check health route answers for each check
 * (DataObservabilityApi.getCheckHealth): the email check's alert is open.
 */
const DATA_CHECK_HEALTH = {
  [DATA_CHECKS[0] ? String(DATA_CHECKS[0]._id) : "none-1"]: {
    health: DataCheckHealth.Passing,
    alert: null,
  },
  [DATA_CHECKS[1] ? String(DATA_CHECKS[1]._id) : "none-2"]: {
    health: DataCheckHealth.Passing,
    alert: null,
  },
  [DATA_CHECKS[2] ? String(DATA_CHECKS[2]._id) : "none-3"]: {
    health: DataCheckHealth.NoAlert,
    alert: null,
  },
  [DATA_CHECKS[3] ? String(DATA_CHECKS[3]._id) : "none-4"]: {
    health: DataCheckHealth.Failing,
    alert: {
      alertId: uuid("75000000", 1),
      number: "ALT-128",
      title: "email looks like an email address is unusually high",
    },
  },
};

function reconciliation(index, data) {
  const record = withProject(new DataReconciliation());
  record._id = uuid("76000000", index);
  record.name = data.name;
  record.sourceMeasure = data.measure || DataReconciliationMeasure.RowCount;
  record.targetMeasure = data.measure || DataReconciliationMeasure.RowCount;
  record.toleranceType = DataReconciliationToleranceType.Percent;
  record.tolerance = 0.5;
  record.intervalInMinutes = 60;
  record.isEnabled = true;
  record.sourceDataAsset = data.source;
  record.sourceDataAssetId = new ObjectID(data.source._id);
  record.targetDataAsset = data.target;
  record.targetDataAssetId = new ObjectID(data.target._id);
  record.sourceValue = data.sourceValue;
  record.targetValue = data.targetValue;
  record.difference =
    data.targetValue === undefined
      ? undefined
      : data.targetValue - data.sourceValue;
  record.differencePercent =
    data.targetValue === undefined
      ? undefined
      : ((data.targetValue - data.sourceValue) / data.sourceValue) * 100;
  record.status = data.status;
  record.statusMessage = data.statusMessage;
  // What saving a reconciliation makes for it: a check of each side, and its monitor.
  record.sourceDataCheckId = new ObjectID(uuid("78000000", index));
  record.targetDataCheckId = new ObjectID(uuid("79000000", index));
  record.monitorId = new ObjectID(uuid("7a000000", index));
  record.comparedAt = new Date("2026-10-16T05:30:00.000Z");
  return record;
}

const DATA_RECONCILIATIONS = isEmpty
  ? []
  : [
      reconciliation(1, {
        name: "Orders: app and warehouse",
        source: APP_ORDERS_TABLE,
        target: ORDERS_TABLE,
        sourceValue: 1204873,
        targetValue: 1204873,
        status: DataReconciliationStatus.InStep,
      }),
      reconciliation(2, {
        name: "Orders after the migration",
        source: APP_ORDERS_TABLE,
        target: ORDERS_TABLE,
        sourceValue: 1204873,
        targetValue: 1198410,
        status: DataReconciliationStatus.Drifted,
      }),
      reconciliation(3, {
        name: "Revenue: billing and finance",
        measure: DataReconciliationMeasure.Sum,
        source: APP_ORDERS_TABLE,
        target: CUSTOMERS_TABLE,
        sourceValue: 98234511.25,
        status: DataReconciliationStatus.Failed,
        statusMessage:
          'column "amount_cents" does not exist in analytics_prod.marts.dim_customers',
      }),
    ];

// ------------------------------------------------------------ the project

/*
 * ?defaultColumns=incidents: the project keeps default columns for the
 * incidents list (Project.defaultTableColumns) - Labels and Owners off -
 * as a Project Owner set them from its Customize Columns; ?defaultColumns=none:
 * it keeps none yet. The server's project (RECORDS.Project) has them, and so
 * does the copy the page holds (ProjectUtil, from the Dashboard's project
 * list), which is seeded once: a default saved from the page and read again
 * after a reload is the page's. Left out, the page holds no project copy, as
 * before.
 */
const PROJECT_DEFAULT_COLUMNS =
  params.get("defaultColumns") === "incidents"
    ? {
        "incidents-table": {
          order: [
            "incidentNumber",
            "title",
            "currentIncidentState",
            "incidentSeverity",
            "monitors",
            "declaredAt:declared",
            "declaredAt:duration",
            "labels",
            "_id",
          ],
          hidden: ["labels", "_id"],
        },
      }
    : null;

/*
 * data=long: who created each record, a long name among them, for whoever
 * switches that column on (#22020). A list that does not show it is not
 * sent it.
 */
if (isLong) {
  [INCIDENTS, ALERTS, MONITORS, STATUS_PAGES].forEach((records) => {
    records.forEach((record, index) => {
      record.createdByActorType = RecordActorType.User;
      record.createdByUser = PEOPLE[(index + 3) % PEOPLE.length];
      record.createdByUserId = new ObjectID(record.createdByUser._id);
    });
  });
}

const PROJECT = (() => {
  const project = new Project();
  project._id = PROJECT_ID;
  project.name = "Acme Commerce";
  if (PROJECT_DEFAULT_COLUMNS) {
    project.defaultTableColumns = PROJECT_DEFAULT_COLUMNS;
  }
  return project;
})();

if (
  params.get("defaultColumns") &&
  !window.localStorage.getItem("project_" + PROJECT_ID)
) {
  window.localStorage.setItem(
    "project_" + PROJECT_ID,
    JSON.stringify(BaseModel.toJSON(PROJECT, Project)),
  );
}

// ------------------------------------------------------------ the records

const RECORDS = {
  Project: [PROJECT],
  Incident: INCIDENTS,
  IncidentState: [IDENTIFIED, ACKNOWLEDGED, RESOLVED],
  IncidentSeverity: [CRITICAL, MAJOR, MINOR],
  IncidentStateTimeline: INCIDENT_TIMELINE,
  IncidentOwnerUser: INCIDENT_OWNERS,
  IncidentOwnerTeam: [],
  Alert: ALERTS,
  AlertState: [
    ALERT_CREATED,
    ALERT_ACKNOWLEDGED,
    ...CERTIFICATE_STATES,
    ALERT_RESOLVED,
  ],
  AlertSeverity: [HIGH_ALERT, LOW_ALERT],
  AlertStateTimeline: ALERT_TIMELINE,
  AlertOwnerUser: [],
  AlertOwnerTeam: [],
  Monitor: window.location.pathname.endsWith("/alerts")
    ? [...MONITORS, ...ALERT_MONITORS]
    : MONITORS,
  MonitorStatus: [OPERATIONAL, DEGRADED, OFFLINE],
  MonitorOwnerUser: MONITOR_OWNERS,
  MonitorOwnerTeam: [],
  StatusPage: STATUS_PAGES,
  StatusPageOwnerUser: STATUS_PAGE_OWNERS,
  StatusPageOwnerTeam: [],
  Team: TEAMS,
  TeamMember: TEAM_MEMBERS,
  TeamOwnerUser: [],
  TeamOwnerTeam: [],
  Label: LABELS,
  User: PEOPLE,
  ...(isCreators
    ? {
        ApiKey: [TERRAFORM],
        Workflow: [ONBOARDING],
      }
    : {}),
  NetworkDeviceRole: DEVICE_ROLES,
  Runbook: RUNBOOKS,
  RunbookOwnerUser: [],
  RunbookOwnerTeam: [],
  DataCheck: DATA_CHECKS,
  DataReconciliation: DATA_RECONCILIATIONS,
  DataAsset: [ORDERS_TABLE, APP_ORDERS_TABLE, CUSTOMERS_TABLE],
};

/*
 * Tables the pages read that hold nothing here: saved views, templates,
 * custom fields and the like. Read and answered with an empty list; any
 * other table is recorded as unmodelled.
 */
const EMPTY_TABLES = [
  "TableView",
  "IncidentTemplate",
  "IncidentNoteTemplate",
  "IncidentCustomField",
  "AlertNoteTemplate",
  "AlertCustomField",
  "MonitorCustomField",
  "MonitorProbe",
  "StatusPageCustomField",
  "TeamPermission",
  "ProjectUser",
  "MonitorTemplate",
  "OnCallDutyPolicy",
  "Probe",
  "TeamCustomField",
  "CustomRole",
  "CustomRolePermission",
];

function matchesCondition(record, key, condition) {
  const value = record[key];
  if (condition instanceof MultiSearch) {
    const needle = String(condition.value || "").toLowerCase();
    return condition.fields.some((field) => {
      return String(record[field] || "")
        .toLowerCase()
        .includes(needle);
    });
  }
  if (condition instanceof Search) {
    return String(value || "")
      .toLowerCase()
      .includes(String(condition.value || "").toLowerCase());
  }
  if (condition instanceof Includes) {
    const wanted = condition.values.map(idOf);
    if (Array.isArray(value)) {
      return value.some((item) => wanted.includes(idOf(item)));
    }
    return wanted.includes(idOf(value));
  }
  if (condition instanceof FilterGroups) {
    const isOneMatched = condition.groups.some((group) => {
      return matchesQuery(record, group);
    });
    return condition.match === FilterGroupsMatch.NoneOf
      ? !isOneMatched
      : isOneMatched;
  }
  // An empty column holds none of them, as an empty text matches none here.
  if (
    condition instanceof IncludesNone ||
    condition instanceof IncludesNoneOrNull
  ) {
    const unwanted = condition.values.map(idOf);
    if (Array.isArray(value)) {
      return !value.some((item) => unwanted.includes(idOf(item)));
    }
    return !unwanted.includes(idOf(value));
  }
  if (condition instanceof NotEqual) {
    return idOf(value) !== idOf(condition.value);
  }
  if (typeof condition === "boolean") {
    return Boolean(value) === condition;
  }
  if (condition instanceof ObjectID || typeof condition === "string") {
    return idOf(value) === idOf(condition);
  }
  if (typeof condition === "number") {
    return Number(value) === condition;
  }
  // A condition on a related record's own columns ({ user: { name } }).
  if (Object.getPrototypeOf(condition) === Object.prototype) {
    return Boolean(value) && matchesQuery(value, condition);
  }
  return true;
}

function matchesQuery(record, query) {
  for (const [key, condition] of Object.entries(query || {})) {
    if (condition === undefined || condition === null || key === "projectId") {
      continue;
    }
    if (!matchesCondition(record, key, condition)) {
      return false;
    }
  }
  return true;
}

function sortValue(value) {
  if (value instanceof Date) {
    return value.getTime();
  }
  if (value && typeof value === "object") {
    return String(value.name || value.toString() || "").toLowerCase();
  }
  if (typeof value === "string") {
    return value.toLowerCase();
  }
  return value;
}

/*
 * By who created them: the people by name, first or last to first, and what
 * is no person after them all, a kind at a time. What a row does not hold
 * comes last, as the database has it.
 */
function sortByCreator(rows, sort) {
  const byName = sort.createdByUser.name;
  const direction =
    (byName.direction || byName) === SortOrder.Descending ? -1 : 1;
  const compare = (first, second, way) => {
    if (!first || !second) {
      return first ? -1 : second ? 1 : 0;
    }
    return first === second ? 0 : first < second ? -way : way;
  };
  return [...rows].sort((first, second) => {
    return (
      compare(
        sortValue(first.createdByUser),
        sortValue(second.createdByUser),
        direction,
      ) || compare(first.createdByActorType, second.createdByActorType, 1)
    );
  });
}

function sortRows(rows, sort) {
  const [field, order] = Object.entries(sort || {})[0] || [];
  if (!field) {
    return rows;
  }
  if (field === "createdByUser") {
    return sortByCreator(rows, sort);
  }
  const direction = order === SortOrder.Descending ? -1 : 1;
  return [...rows].sort((first, second) => {
    const a = sortValue(first[field]);
    const b = sortValue(second[field]);
    return a > b ? direction : a < b ? -direction : 0;
  });
}

function serialize(value) {
  return JSON.parse(JSON.stringify(value || {}));
}

function failsFor(tableName) {
  return failingTable === "all" || failingTable === tableName;
}

// ------------------------------------------------------------ permissions

const heldPermission =
  role === "none"
    ? null
    : role === "viewer"
      ? Permission.Viewer
      : Permission.ProjectOwner;

UserUtil.isMasterAdmin = () => false;
UserUtil.getUserId = () => new ObjectID(USER_ID);
/*
 * The people gallery lists users, whom a signed-in member may read
 * (Logged in User); every other page holds only the member's role. A member
 * with no role here holds what every member of a project does.
 */
PermissionUtil.getAllPermissions = () =>
  !heldPermission
    ? [Permission.ProjectUser, Permission.CurrentUser]
    : galleryTable === "people" && window.location.pathname.endsWith("/tables")
      ? [heldPermission, Permission.CurrentUser]
      : [heldPermission];
PermissionUtil.getProjectPermissions = () => ({
  _type: "UserTenantAccessPermission",
  projectId: new ObjectID(PROJECT_ID),
  permissions: [
    {
      _type: "UserPermission",
      permission: heldPermission || Permission.ProjectUser,
      labelIds: [],
      isBlockPermission: false,
    },
  ],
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
ModelAPI.getCommonHeaders = () => ({ tenantid: PROJECT_ID });

// ------------------------------------------------------------ the live connection

window.__fixture.liveSubscriptions = [];

Realtime.isStarted = () => {
  return true;
};

Realtime.listenToModelEvent = (listen, onEvent) => {
  const subscription = {
    tableName: new listen.modelType().tableName,
    eventType: listen.eventType,
    tenantId: String(listen.tenantId),
    isStopped: false,
  };

  window.__fixture.liveSubscriptions.push(subscription);

  /*
   * The handler stays off the recorded subscription, so the suite can read
   * the list as plain data.
   */
  const announcements = (window.__liveHandlers = window.__liveHandlers || []);
  announcements.push({ subscription, onEvent });

  return () => {
    subscription.isStopped = true;
  };
};

// The server announcing that a record of a table was created, changed or deleted.
window.__fixture.announce = (tableName, eventType, id) => {
  for (const { subscription, onEvent } of window.__liveHandlers || []) {
    if (
      !subscription.isStopped &&
      subscription.tableName === tableName &&
      subscription.eventType === eventType
    ) {
      onEvent(id || "");
    }
  }
};

let declaredByOthers = 0;

// Someone else declares an incident: it is the server's newest.
window.__fixture.declareIncident = (title) => {
  declaredByOthers += 1;
  const record = incident(900 + declaredByOthers, {
    title,
    state: IDENTIFIED,
    severity: CRITICAL,
    monitors: [],
    declaredAt: new Date(
      Date.parse("2026-10-16T05:30:00.000Z") + declaredByOthers * 1000,
    ).toISOString(),
  });
  INCIDENTS.unshift(record);
  return String(record._id);
};

// Something raises an alert: it is the server's newest.
window.__fixture.raiseAlert = (title) => {
  declaredByOthers += 1;
  const record = alertRecord(900 + declaredByOthers, {
    title,
    state: ALERT_CREATED,
    severity: HIGH_ALERT,
    createdAt: new Date(
      Date.parse("2026-10-16T05:30:00.000Z") + declaredByOthers * 1000,
    ).toISOString(),
  });
  ALERTS.unshift(record);
  return String(record._id);
};

// ------------------------------------------------------------ the data API

ModelAPI.getList = async (options) => {
  const tableName = new options.modelType().tableName;
  const skip = Number(options.skip || 0);
  const limit = Number(options.limit || 50);
  window.__fixture.listRequests.push({
    tableName,
    query: serialize(options.query),
    select: serialize(options.select),
    sort: serialize(options.sort),
    skip,
    limit,
  });

  await waitFor(delay);

  if (
    ownersDelay &&
    (tableName.endsWith("OwnerUser") || tableName.endsWith("OwnerTeam"))
  ) {
    await waitFor(ownersDelay);
  }

  if (failsFor(tableName)) {
    throw new Error(`Could not reach the server to load ${tableName}.`);
  }

  if (!RECORDS[tableName]) {
    if (!EMPTY_TABLES.includes(tableName)) {
      window.__fixture.unmodelled.push(`getList ${tableName}`);
    }
    return { data: [], count: 0, skip, limit };
  }

  const matched = RECORDS[tableName].filter((record) => {
    return matchesQuery(record, options.query);
  });

  /*
   * Labels the way the server reads them (LabelService.getReadSort): in
   * natural order by name when asked for in no order or by name, the
   * other way round for a name sorted the other way.
   */
  const labelSort = Object.entries(options.sort || {})[0];
  const items =
    tableName === "Label" && (!labelSort || labelSort[0] === "name")
      ? labelSort && labelSort[1] === SortOrder.Descending
        ? sortLabels(matched).reverse()
        : sortLabels(matched)
      : sortRows(matched, options.sort);

  return {
    data: items.slice(skip, skip + limit),
    count: items.length,
    skip,
    limit,
  };
};

ModelAPI.getCount = async (options) => {
  const tableName = new options.modelType().tableName;
  if (!RECORDS[tableName]) {
    return 0;
  }
  return RECORDS[tableName].filter((record) => {
    return matchesQuery(record, options.query);
  }).length;
};

/*
 * How many records a table holds, as the server counts them: a product
 * list asks it once, to explain the product under its empty table while
 * the project has none (Components/ProductOnboarding).
 */
ModelAPI.count = async (options) => {
  const tableName = new options.modelType().tableName;
  window.__fixture.countRequests.push({
    tableName,
    query: serialize(options.query),
  });

  if (failsFor(tableName)) {
    throw new Error(`Could not reach the server to count ${tableName}.`);
  }

  if (!RECORDS[tableName] && !EMPTY_TABLES.includes(tableName)) {
    window.__fixture.unmodelled.push(`count ${tableName}`);
  }

  return ModelAPI.getCount(options);
};

/*
 * A strip of tiles over a list reads its numbers in one grouped count
 * (#12436): the Monitors list's, its monitors by status and by whether
 * monitoring is off, where it asked one count a tile. Answered from the
 * records a count reads, as the server groups them.
 */
ModelAPI.countByGroup = async (options) => {
  const tableName = new options.modelType().tableName;
  window.__fixture.countRequests.push({
    tableName,
    query: serialize(options.query),
    groupBy: [...options.groupBy],
  });

  if (failsFor(tableName)) {
    throw new Error(`Could not reach the server to count ${tableName}.`);
  }

  if (!RECORDS[tableName] && !EMPTY_TABLES.includes(tableName)) {
    window.__fixture.unmodelled.push(`countByGroup ${tableName}`);
  }

  return countByGroupOf({
    records: (RECORDS[tableName] || []).filter((record) => {
      return matchesQuery(record, options.query);
    }),
    groupBy: options.groupBy,
  });
};

ModelAPI.getItem = async (options) => {
  const tableName = new options.modelType().tableName;
  const id = idOf(options.id);
  window.__fixture.itemRequests.push({ tableName, id });
  await waitFor(delay);
  return (
    (RECORDS[tableName] || []).find((record) => idOf(record._id) === id) || null
  );
};

ModelAPI.updateById = async (options) => {
  const tableName = new options.modelType().tableName;
  const id = idOf(options.id);
  window.__fixture.updates.push({
    tableName,
    id,
    data: serialize(options.data),
  });
  const record = (RECORDS[tableName] || []).find((candidate) => {
    return idOf(candidate._id) === id;
  });
  if (record) {
    Object.assign(record, options.data);
    /*
     * A value written by its id (a row's Change Severity) is read back
     * through its link, as the server joins it.
     */
    for (const [idColumn, [link, table]] of Object.entries(LINKED_VALUES)) {
      if (options.data && options.data[idColumn]) {
        record[link] =
          RECORDS[table].find((value) => {
            return idOf(value._id) === idOf(options.data[idColumn]);
          }) || record[link];
      }
    }
    // So are the labels a state is for, which its form writes by their ids.
    if (options.data && options.data.onlyForLabels) {
      record.onlyForLabels = options.data.onlyForLabels.map((written) => {
        return LABELS.find((known) => idOf(known) === idOf(written));
      });
    }
  }
};

/*
 * A row of a list put in order by dragging, moved to the place another row
 * of it holds: POST <the list's path>/:id/move { placeOfId }, which a drop,
 * or the keyboard's move, sends (Types/Database/MoveInList, #9609). Moved
 * as the server moves a drag-ordered list's row (ListOrderMaintainer
 * .getMoveChanges): the list in its order, the row put in the other's
 * place, the list numbered again - each row given another number written,
 * and answered under the list's own column.
 */
ModelAPI.moveInList = async (options) => {
  const model = new options.modelType();
  const tableName = model.tableName;
  const id = idOf(options.id);
  const placeOfId = idOf(options.placeOfId);
  window.__fixture.moves.push({ tableName, id, placeOfId });

  await waitFor(delay);

  const listOrder = model.getListOrder();
  const rows = RECORDS[tableName];
  const move =
    rows && listOrder
      ? getListOrderMoveChanges({
          items: rows.map((row) => {
            return {
              id: idOf(row._id),
              value: row[listOrder.column],
              createdAt: row.createdAt,
            };
          }),
          itemId: id,
          placeOfId,
          sortOrder: listOrder.sortOrder,
        })
      : null;

  if (!move || move.kind !== "moved") {
    window.__fixture.unmodelled.push(`move ${tableName}`);
    return { changedRows: [] };
  }

  for (const change of move.changes) {
    const row = rows.find((candidate) => {
      return idOf(candidate._id) === change.id;
    });
    row[listOrder.column] = change.value;
  }

  return {
    changedRows: move.changes.map((change) => {
      return { id: change.id, order: change.value };
    }),
  };
};

// The values a record links to by an id column: the link, and its table.
const LINKED_VALUES = {
  incidentSeverityId: ["incidentSeverity", "IncidentSeverity"],
  alertSeverityId: ["alertSeverity", "AlertSeverity"],
};

ModelAPI.deleteItem = async (options) => {
  const tableName = new options.modelType().tableName;
  const id = idOf(options.id);
  window.__fixture.deletes.push({ tableName, id });
  const rows = RECORDS[tableName] || [];
  const index = rows.findIndex((record) => idOf(record._id) === id);
  if (index >= 0) {
    rows.splice(index, 1);
  }
};

// The member the fixture signs in, as an owner row names them.
const VIEWER = new UserModel();
VIEWER._id = USER_ID;
VIEWER.name = new Name("Morgan Lee");
VIEWER.email = new Email("morgan@acme-commerce.example");

// A created record's own values: ids as text, objects left out.
function plainOf(model) {
  const plain = {};
  for (const [key, value] of Object.entries(model)) {
    if (value === undefined || value === null) {
      continue;
    }
    if (value instanceof ObjectID) {
      plain[key] = value.toString().toLowerCase();
    } else if (typeof value !== "object" && typeof value !== "function") {
      plain[key] = value;
    }
  }
  return plain;
}

/*
 * A record created as the API creates it. A state timeline row moves its
 * incident or alert into the state, as the server's timeline service does,
 * so the list read again shows it there; an owner row names its person.
 */
const STATE_MOVES = {
  IncidentStateTimeline: {
    records: "Incident",
    states: "IncidentState",
    recordId: "incidentId",
    stateId: "incidentStateId",
    current: "currentIncidentState",
  },
  AlertStateTimeline: {
    records: "Alert",
    states: "AlertState",
    recordId: "alertId",
    stateId: "alertStateId",
    current: "currentAlertState",
  },
};

ModelAPI.create = async (options) => {
  const model = options.model;
  const tableName =
    model.tableName || new options.modelType().tableName || "unknown";
  window.__fixture.creates.push({ tableName, data: plainOf(model) });

  await waitFor(delay);

  if (!RECORDS[tableName]) {
    window.__fixture.unmodelled.push(`create ${tableName}`);
    return { data: model };
  }

  model._id = uuid("83000000", window.__fixture.creates.length);

  const move = STATE_MOVES[tableName];
  if (move) {
    const record = RECORDS[move.records].find((candidate) => {
      return idOf(candidate._id) === idOf(model[move.recordId]);
    });
    const state = RECORDS[move.states].find((candidate) => {
      return idOf(candidate._id) === idOf(model[move.stateId]);
    });
    if (record && state) {
      record[move.current] = state;
      record[`${move.current}Id`] = new ObjectID(state._id);
    }
    model.startsAt = new Date();
  }

  if (tableName.endsWith("OwnerUser")) {
    model.user =
      [...PEOPLE, VIEWER].find((person) => {
        return idOf(person._id) === idOf(model.userId);
      }) || null;
  }

  RECORDS[tableName].push(model);
  return { data: model };
};

/*
 * What a form saves with: a new record is created, and an edited one is
 * written under its id, with the columns its form sent.
 */
ModelAPI.createOrUpdate = async (options) => {
  if (options.formType === FormType.Create) {
    return await ModelAPI.create(options);
  }

  await ModelAPI.updateById({
    modelType: options.modelType,
    id: options.model._id,
    data: Object.fromEntries(
      Object.entries(options.model).filter(([column, value]) => {
        return column !== "_id" && value !== undefined;
      }),
    ),
  });
  return { data: options.model };
};

/*
 * GET /used-by/<kind>/<id>: what still uses a record, which a list's row
 * Delete and Archive read before they ask (UsedBy/UsedByListActions,
 * #7435). Nothing in these lists refers to another of their records, so
 * every relation of the kind counts none, as UsedByService.getSummary
 * answers then - a family's with no parts. Null for any other address.
 */
function usedBySummaryOf(address) {
  const match = /\/used-by\/([^/]+)\/([^/]+)$/.exec(
    new URL(address, window.location.origin).pathname,
  );

  if (!match || !isUsedByRecordKind(match[1])) {
    return null;
  }

  const [, recordKind, recordId] = match;
  window.__fixture.usedByReads.push({ recordKind, recordId });

  return {
    recordKind,
    recordId,
    groups: getUsedByRelations(recordKind).map((description) => {
      const group = {
        relation: description.relation,
        rowKind: description.rowKind,
        count: 0,
        hiddenCount: 0,
        rows: [],
      };
      if (description.family) {
        group.parts = [];
      }
      return group;
    }),
  };
}

/*
 * Which teams share a name (#9746): GET /shared-names/team, which Settings >
 * Teams asks with every read of its rows, to mark them. Answered as the
 * server finds them (UniqueNameInProject.findRecordsSharingName): the
 * project's teams grouped by their names as they read, in lower case, each
 * group of two or more. None here: every team has its own name.
 */
function sharedTeamNames() {
  const byName = new Map();

  for (const record of RECORDS.Team) {
    const key = getNameKey(record.name);
    byName.set(key, [...(byName.get(key) || []), idOf(record._id)]);
  }

  return {
    groups: [...byName.values()].filter((ids) => {
      return ids.length > 1;
    }),
  };
}

/*
 * The kinds a project can require unique names for that these pages list:
 * each list of them asks which of its records share a name after each read
 * of its rows (GET /shared-names/Monitor, #11021; ModelTable's TwinMarks),
 * answered as the server finds them, from the rows the list reads
 * (tableReadAs; SuiteHelpers/SharedNameAnswers). None here: every record
 * has its own name.
 */
const SHARED_NAME_KINDS = [
  {
    modelType: Monitor,
    records: () => {
      return RECORDS[tableReadAs("Monitor")];
    },
  },
  {
    modelType: DataReconciliation,
    records: () => {
      return RECORDS.DataReconciliation;
    },
  },
];

API.get = async (options) => {
  const address = options && options.url ? options.url.toString() : "";

  const usedBy = usedBySummaryOf(address);
  if (usedBy) {
    return { data: usedBy };
  }

  if (address.endsWith(getSharedNamesRoute(SharedNameKind.Team))) {
    return { data: sharedTeamNames() };
  }

  const twins = answerSharedNames({ url: address, kinds: SHARED_NAME_KINDS });
  if (twins) {
    return { data: twins };
  }

  // Project-level active monitor template changes banner (#11454): none running.
  if (address.endsWith("/monitor-template-change/project/active")) {
    return { data: { changes: [] } };
  }

  window.__fixture.unmodelled.push(`API.get ${address}`);
  return { data: { data: [], count: 0 } };
};

API.post = async (options) => {
  const address = options && options.url ? options.url.toString() : "";

  // Whether each check of the page passes now (DataObservabilityApi.getCheckHealth).
  if (address.endsWith(DATA_OBSERVABILITY_API_ROUTES.checkHealth)) {
    const asked = (options.data && options.data.dataCheckIds) || [];
    const checks = {};
    for (const id of asked) {
      if (DATA_CHECK_HEALTH[id]) {
        checks[id] = DATA_CHECK_HEALTH[id];
      }
    }
    return { data: { checks } };
  }

  /*
   * The count beside Overview in the Data Observability menu, which every
   * page of it asks once (DataObservabilityApi.getAttentionCount, #6552).
   * The checks' own page stands alone here: nothing is counted.
   */
  if (address.endsWith(DATA_OBSERVABILITY_API_ROUTES.attentionCount)) {
    return { data: { count: 0 } };
  }

  /*
   * The Monitors list's Last checked and Response time (#12427): the page's
   * monitor ids, sent to POST /monitor/list-telemetry, which the server
   * answers with an entry for each monitor that has a probe row. These
   * monitors have none (MonitorProbe is empty), so the answer holds no
   * entry and the cells show dashes.
   */
  if (address.endsWith(`/monitor${MONITOR_LIST_TELEMETRY_PATH}`)) {
    return { data: { monitors: [] } };
  }

  window.__fixture.unmodelled.push(
    `API.post ${options && options.url ? options.url.toString() : ""}`,
  );
  return { data: { data: [], count: 0 } };
};

// ------------------------------------------------------------- the gallery

const KIND_ROWS = isEmpty
  ? []
  : MONITORS.slice(0, 4).map((source, index) => {
      // Copies, so the Monitors page keeps its own rows as they are.
      const record = monitor(
        200 + index,
        source.name,
        source.description,
        source.monitorType,
        source.currentMonitorStatus,
        { labels: source.labels },
      );
      /*
       * Every other row leaves its optional values unset - but its labels
       * under data=labels, so a phone's card shows four labels and the
       * fold of five ("2 more labels") too.
       */
      if (index % 2 === 1) {
        record.description = "";
        if (!isNumberedLabels) {
          record.labels = [];
        }
      }
      record.disableActiveMonitoring = index === 2;
      return record;
    });

RECORDS.GalleryMonitor = KIND_ROWS;

/*
 * The gallery's give table (?table=give): a list just too wide for a card
 * beside a side menu (938px at a 1280px window, 936 here at 1002) - a host
 * name on one line, a header far wider than its values ("Poll Interval
 * (Minutes)" over a 5) - which fits by giving way: its header's names break
 * between their words, then its long values are cut short a little more,
 * never below 8rem. Its date, count and status stay whole. Wider than
 * 1214px it fits as it is; at 1120 its header's names wrap and nothing is
 * cut short; at 840 it does not fit even so, and scrolls as before.
 */
RECORDS.GiveMonitor = isEmpty
  ? []
  : [
      ["Checkout API", "web-prod-03.eu-west-1.acme-commerce.internal", 0],
      ["Edge Gateway", "edge-gw-primary.us-east-2.acme-commerce.internal", 1],
      ["Search", "search-indexer-7.eu-west-1.acme-commerce.internal", 2],
      [
        "Billing Reconciler",
        "billing-worker-2.eu-central-1.acme-commerce.internal",
        3,
      ],
    ].map(([name, host, index]) => {
      const record = monitor(
        300 + index,
        name,
        host,
        MonitorType.API,
        index === 1 ? DEGRADED : OPERATIONAL,
      );
      record.createdAt = new Date(Date.UTC(2026, 9, 20 - index, 9, 15));
      return record;
    });

function GalleryKinds() {
  return (
    <ModelTable
      modelType={Monitor}
      id="gallery-kinds"
      name="Gallery: every kind of column"
      userPreferencesKey="gallery-kinds"
      isDeleteable={true}
      isEditable={true}
      isCreateable={true}
      isViewable={true}
      showViewIdButton={true}
      showRefreshButton={true}
      searchableFields={["name", "description"]}
      viewPageRoute={Navigation.getCurrentRoute()}
      bulkActions={{ buttons: [] }}
      cardProps={{
        title: "Every kind of column",
        description:
          "Text, a sentence that wraps, a pill, labels, a date, a yes/no, a number and an empty value.",
      }}
      formFields={[
        {
          field: { name: true },
          title: "Name",
          fieldType: "Text",
          required: true,
        },
      ]}
      filters={[]}
      columns={[
        { field: { name: true }, title: "Name", type: FieldType.Text },
        {
          field: { description: true },
          title: "Description",
          type: FieldType.LongText,
          wrapContent: true,
        },
        {
          field: { currentMonitorStatus: { name: true, color: true } },
          title: "Monitor Status",
          type: FieldType.Entity,
          getElement: (item) => {
            return item.currentMonitorStatus ? (
              <Pill
                color={item.currentMonitorStatus.color}
                text={item.currentMonitorStatus.name}
              />
            ) : (
              <></>
            );
          },
        },
        {
          field: { labels: { name: true, color: true } },
          title: "Labels",
          type: FieldType.EntityArray,
          getElement: (item) => {
            return <LabelsElement labels={item.labels || []} />;
          },
        },
        {
          field: { createdAt: true },
          title: "Created",
          type: FieldType.DateTime,
        },
        {
          field: { disableActiveMonitoring: true },
          title: "Paused",
          type: FieldType.Boolean,
        },
        {
          field: { monitorType: true },
          title: "Monitor Type",
          type: FieldType.Text,
        },
      ]}
    />
  );
}

function GalleryWide() {
  return (
    <ModelTable
      modelType={Incident}
      id="gallery-wide"
      name="Gallery: many columns"
      userPreferencesKey="gallery-wide"
      isDeleteable={true}
      isEditable={false}
      isCreateable={false}
      isViewable={true}
      viewPageRoute={Navigation.getCurrentRoute()}
      cardProps={{
        title: "A table with many columns",
        description: "Wider than the card: the rows scroll sideways.",
      }}
      filters={[]}
      selectMoreFields={{ incidentNumberWithPrefix: true }}
      columns={[
        {
          field: { incidentNumber: true },
          title: "Incident Number",
          type: FieldType.Number,
        },
        { field: { title: true }, title: "Title", type: FieldType.Text },
        {
          field: { currentIncidentState: { name: true, color: true } },
          title: "Current State",
          type: FieldType.Entity,
          getElement: (item) => {
            return (
              <Pill
                isMinimal={true}
                color={item.currentIncidentState.color}
                text={item.currentIncidentState.name}
              />
            );
          },
        },
        {
          field: { incidentSeverity: { name: true, color: true } },
          title: "Incident Severity",
          type: FieldType.Entity,
          getElement: (item) => {
            return (
              <Pill
                isMinimal={true}
                color={item.incidentSeverity.color}
                text={item.incidentSeverity.name}
              />
            );
          },
        },
        {
          field: { declaredAt: true },
          title: "Declared At",
          type: FieldType.DateTime,
        },
        /*
         * A column in the middle holds a pill that says why when it is
         * focused (ExplainedPill, as the reminder rules' "Never reminds"):
         * Tab scrolls a row only as far as the box's edge, under the stuck
         * Actions column, and the keyboard must find it clear of it.
         */
        {
          field: { isPrivate: true },
          title: "Reminders",
          type: FieldType.Element,
          disableSort: true,
          getElement: (item) => {
            return (
              <ExplainedPill
                color={Yellow}
                text="Never reminds"
                explanation="This rule never sends a reminder: it waits for the event to start and stops when it starts. Pick when to remind."
                dataTestId={`never-reminds-${item.incidentNumber}`}
              />
            );
          },
        },
        {
          field: { createdAt: true },
          title: "Created At",
          type: FieldType.DateTime,
        },
        {
          field: { description: true },
          title: "Description",
          type: FieldType.Text,
        },
        {
          field: { labels: { name: true, color: true } },
          title: "Labels",
          type: FieldType.EntityArray,
          getElement: (item) => {
            return <LabelsElement labels={item.labels || []} />;
          },
        },
        {
          field: { isPrivate: true },
          title: "Is Private",
          type: FieldType.Boolean,
        },
      ]}
    />
  );
}

function GalleryPlain() {
  return (
    <ModelTable
      modelType={Monitor}
      id="gallery-plain"
      name="Gallery: a table outside a card"
      userPreferencesKey="gallery-plain"
      isDeleteable={false}
      isEditable={false}
      isCreateable={false}
      isViewable={false}
      filters={[]}
      columns={[
        { field: { name: true }, title: "Name", type: FieldType.Text },
        {
          field: { monitorType: true },
          title: "Monitor Type",
          type: FieldType.Text,
        },
        {
          field: { createdAt: true },
          title: "Created",
          type: FieldType.Date,
        },
      ]}
    />
  );
}

/*
 * A list whose rows' names are not a line of text: the Dashboard's own
 * person, a picture beside a name over an email (a team's members, a
 * project's people). Such a name keeps its 20rem cap even in a table with
 * room to spare - set free, it would wrap inside itself.
 */
function GalleryPeople() {
  return (
    <ModelTable
      modelType={UserModel}
      id="gallery-people"
      name="Gallery: people"
      userPreferencesKey="gallery-people"
      isDeleteable={false}
      isEditable={false}
      isCreateable={false}
      isViewable={false}
      filters={[]}
      cardProps={{
        title: "People",
        description: "Each name drawn beside a picture, over an email.",
      }}
      columns={[
        {
          field: { name: true, email: true },
          title: "Person",
          type: FieldType.Element,
          getElement: (item) => {
            return <UserElement user={item} />;
          },
        },
        { field: { email: true }, title: "Email", type: FieldType.Email },
      ]}
    />
  );
}

function GalleryGive() {
  return (
    <ModelTable
      modelType={Monitor}
      id="gallery-give"
      name="Gallery: a table that gives way"
      userPreferencesKey="gallery-give"
      isDeleteable={true}
      isEditable={false}
      isCreateable={false}
      isViewable={true}
      viewPageRoute={Navigation.getCurrentRoute()}
      cardProps={{
        title: "Hosts",
        description: "A list just too wide for its card: it gives way to fit.",
      }}
      filters={[]}
      columns={[
        { field: { name: true }, title: "Name", type: FieldType.Text },
        {
          field: { description: true },
          title: "Host Name",
          type: FieldType.Text,
        },
        {
          field: { _id: true },
          title: "Poll Interval (Minutes)",
          type: FieldType.Number,
          disableSort: true,
          getElement: () => {
            return <span>5</span>;
          },
        },
        {
          field: { currentMonitorStatus: { name: true, color: true } },
          title: "Monitor Status",
          type: FieldType.Entity,
          getElement: (item) => {
            return (
              <Pill
                color={item.currentMonitorStatus.color}
                text={item.currentMonitorStatus.name}
              />
            );
          },
        },
        {
          field: { createdAt: true },
          title: "Created",
          type: FieldType.Date,
        },
      ]}
    />
  );
}

/*
 * A table a page draws itself, not on the shared Table: an SNMP monitor's
 * network interfaces, as its summary draws them (SnmpInterfacesView), in a
 * card with no ⋯ - so its Reset column widths is beside its last column's
 * name. One interface has a long name and alias.
 */
const HAND_BUILT_INTERFACES = [
  {
    interfaceIndex: 1,
    name: "GigabitEthernet0/0/1",
    alias: "uplink to core-sw-01 (fibre, rack 12, patch 7)",
    isOperationallyUp: true,
    isAdministrativelyUp: true,
    speedInBitsPerSecond: 1000000000,
    inBitsPerSecond: 182000000,
    outBitsPerSecond: 96500000,
    utilizationPercent: 18,
    errorsPerSecond: 0,
  },
  {
    interfaceIndex: 2,
    name: "GigabitEthernet0/0/2",
    alias: "office floor 3",
    isOperationallyUp: false,
    isAdministrativelyUp: true,
    speedInBitsPerSecond: 1000000000,
    inBitsPerSecond: 0,
    outBitsPerSecond: 0,
    utilizationPercent: 0,
    errorsPerSecond: 2,
  },
  {
    interfaceIndex: 3,
    name: "Loopback0",
    isOperationallyUp: true,
    isAdministrativelyUp: true,
    speedInBitsPerSecond: 8000000000,
    inBitsPerSecond: 1200,
    outBitsPerSecond: 1200,
    utilizationPercent: 0,
    errorsPerSecond: 0,
  },
  {
    interfaceIndex: 4,
    name: "TenGigabitEthernet1/1/1",
    isOperationallyUp: false,
    isAdministrativelyUp: false,
    speedInBitsPerSecond: 10000000000,
  },
];

function GalleryHandBuilt() {
  return (
    <Card
      title="Interfaces"
      description="A table a page draws itself, in a card with no options."
    >
      <SnmpInterfacesView interfaces={HAND_BUILT_INTERFACES} />
    </Card>
  );
}

/*
 * Another table a page draws itself, whose last column is drawn at its end
 * over numbers: a web vital's routes, slowest first (the RUM overview's
 * INP by route), in its own card with no ⋯ - so its Reset column widths
 * goes before the Rating column's name, which stays over its values.
 */
const VITAL_ROUTES = [
  { route: "/checkout/:cartId/payment/confirm", value: 612 },
  { route: "/products/:id", value: 284 },
  { route: "/search", value: 143 },
  { route: "/", value: 96 },
];

function GalleryVitals() {
  return (
    <WebVitalRouteBreakdownCard
      vital={{
        key: "inp",
        label: "Interaction to Next Paint",
        description: "How long the page takes to answer a click or a key.",
        value: 238,
        unit: "ms",
        thresholds: { warn: 200, danger: 500 },
        metricName: "web_vital.inp",
      }}
      breakdown={{
        routeAttribute: "app.route",
        routes: VITAL_ROUTES,
        totalRoutes: VITAL_ROUTES.length,
        failed: false,
      }}
      loading={false}
    />
  );
}

const GALLERY = {
  kinds: GalleryKinds,
  wide: GalleryWide,
  plain: GalleryPlain,
  people: GalleryPeople,
  give: GalleryGive,
  handbuilt: GalleryHandBuilt,
  vitals: GalleryVitals,
};

/*
 * The gallery's kinds and give tables read monitors through names of their
 * own, so their rows can leave values unset without changing the Monitors
 * page's: the table a read of <tableName> is answered from on this page,
 * for its rows and for which of them share a name (SHARED_NAME_KINDS).
 */
function tableReadAs(tableName) {
  if (
    tableName !== "Monitor" ||
    !window.location.pathname.endsWith("/tables")
  ) {
    return tableName;
  }
  if (galleryTable === "kinds") {
    return "GalleryMonitor";
  }
  if (galleryTable === "give") {
    return "GiveMonitor";
  }
  return tableName;
}

const galleryGetList = ModelAPI.getList;
ModelAPI.getList = async (options) => {
  const tableName = new options.modelType().tableName;
  const readAs = tableReadAs(tableName);
  if (readAs === tableName) {
    return galleryGetList(options);
  }
  return galleryGetList({
    ...options,
    modelType: function GalleryRows() {
      return { tableName: readAs };
    },
  });
};

/*
 * The Dashboard looks every string up by its English text, so the separators
 * i18next reads in a key (the "." and ":" of a sentence) are turned off, as
 * the Dashboard's own setup does.
 */
/*
 * English, the fallback, is in the bundle; German, Japanese and Persian are
 * each a chunk of its own, loaded only by a page drawn in that language, as
 * the Dashboard loads a locale (src/Utils/I18nLocaleLoader.ts), and built as
 * the Dashboard ships them (server.js, SuiteHelpers/FixtureLocalesBuild.js).
 * Imported whole, they were parsed on every page load of every test (#8366).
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
if (language === "fa") {
  document.documentElement.dir = "rtl";
}

function Shell(props) {
  const navigate = useNavigate();
  Navigation.setNavigateHook((to, options) => {
    window.__fixture.navigations.push(to.toString());
    return navigate(to, options);
  });
  Navigation.setLocation(useLocation());
  Navigation.setParams(useParams());
  const Page = props.page;
  return (
    <main
      className={`mx-auto px-4 py-8 sm:px-8 ${isAsWideAsTheWindow ? "max-w-full" : "max-w-[1500px]"}`}
    >
      <div className="mb-7 text-sm text-gray-500" data-testid="fixture-trail">
        {props.trail}
      </div>
      <Page
        pageRoute={Navigation.getCurrentRoute()}
        currentProject={null}
        hasPaymentMethod={true}
      />
    </main>
  );
}

/*
 * A page in its product's real layout - the Page with its side menu and
 * breadcrumbs - drawn across the window as the Dashboard draws it, not in
 * the gallery's narrower column: the card is as wide as it is in the
 * product.
 */
function LayoutShell(props) {
  const navigate = useNavigate();
  Navigation.setNavigateHook((to, options) => {
    window.__fixture.navigations.push(to.toString());
    return navigate(to, options);
  });
  Navigation.setLocation(useLocation());
  Navigation.setParams(useParams());
  const Layout = props.layout;
  return (
    <Layout
      pageRoute={Navigation.getCurrentRoute()}
      currentProject={null}
      hasPaymentMethod={true}
    />
  );
}

// One of the layout's pages, where its <Outlet /> is.
function InLayout(props) {
  const Page = props.page;
  return (
    <Page
      pageRoute={Navigation.getCurrentRoute()}
      currentProject={null}
      hasPaymentMethod={true}
    />
  );
}

function GalleryPage() {
  const Table = GALLERY[galleryTable] || GalleryKinds;
  return <Table />;
}

const BASE = `/dashboard/${PROJECT_ID}`;

/*
 * Navigates as the Dashboard does (its src/Index.tsx): each navigation renders
 * at once, not in a React transition (Tests/Ops/E2EFixtureRouters).
 */
createRoot(document.getElementById("root")).render(
  <BrowserRouter useTransitions={false}>
    <Routes>
      <PageRoute
        path={`${BASE}/incidents`}
        element={<Shell page={IncidentsPage} trail="Incidents" />}
      />
      <PageRoute
        path={`${BASE}/incidents/:modelId`}
        element={<Shell page={() => <p>Incident</p>} trail="Incident" />}
      />
      <PageRoute
        path={`${BASE}/alerts`}
        element={<Shell page={AlertsPage} trail="Alerts" />}
      />
      <PageRoute
        path={`${BASE}/alerts/settings/state`}
        element={
          <Shell
            page={AlertStatesPage}
            trail="Alerts / Settings / Alert State"
          />
        }
      />
      <PageRoute
        path={`${BASE}/alerts/:modelId`}
        element={<Shell page={() => <p>Alert</p>} trail="Alert" />}
      />
      <PageRoute
        path={`${BASE}/monitors`}
        element={<Shell page={MonitorsPage} trail="Monitors" />}
      />
      <PageRoute
        path={`${BASE}/monitors/:modelId`}
        element={<Shell page={() => <p>Monitor</p>} trail="Monitor" />}
      />
      <PageRoute
        path={`${BASE}/status-pages`}
        element={<Shell page={StatusPagesPage} trail="Status Pages" />}
      />
      <PageRoute
        path={`${BASE}/settings/teams`}
        element={<Shell page={TeamsPage} trail="Settings / Teams" />}
      />
      <PageRoute
        path={`${BASE}/network-devices/settings/roles`}
        element={
          <Shell
            page={DeviceRolesPage}
            trail="Network Devices / Settings / Device Roles"
          />
        }
      />
      <PageRoute
        path={`${BASE}/tables`}
        element={<Shell page={GalleryPage} trail="Tables" />}
      />
      <PageRoute
        path={`${BASE}/runbooks`}
        element={<LayoutShell layout={RunbooksLayout} />}
      >
        <PageRoute index element={<InLayout page={RunbooksPage} />} />
      </PageRoute>
      <PageRoute
        path={`${BASE}/runbooks/:modelId`}
        element={<Shell page={() => <p>Runbook</p>} trail="Runbook" />}
      />
      <PageRoute
        path={`${BASE}/data-observability`}
        element={<LayoutShell layout={DataObservabilityLayout} />}
      >
        <PageRoute
          path="checks"
          element={<InLayout page={DataObservabilityChecksPage} />}
        />
        <PageRoute
          path="reconciliations"
          element={<InLayout page={DataObservabilityReconciliationsPage} />}
        />
      </PageRoute>
      <PageRoute
        path={`${BASE}/card-headers`}
        element={<Shell page={CardHeadersPage} trail="Card headers" />}
      />
      <PageRoute
        path="*"
        element={<Shell page={() => <p>Not modelled</p>} trail="Elsewhere" />}
      />
    </Routes>
  </BrowserRouter>,
);
