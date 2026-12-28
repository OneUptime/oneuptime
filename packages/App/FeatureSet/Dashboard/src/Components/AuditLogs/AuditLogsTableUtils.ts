import AuditLog from "Common/Models/AnalyticsModels/AuditLog";
import { AUDIT_LOG_SESSION_RESOURCE_TYPE } from "Common/Types/AuditLog/AuditLogSessionEvent";
import { AUDIT_LOG_SIGN_IN_ATTEMPT_RESOURCE_TYPE } from "Common/Types/AuditLog/AuditLogSignInFailure";
import {
  AUDIT_LOG_STATUS_PAGE_READER_ACTOR_TYPE,
  AUDIT_LOG_STATUS_PAGE_SESSION_RESOURCE_TYPE,
} from "Common/Types/AuditLog/AuditLogStatusPageSession";
import Includes from "Common/Types/BaseDatabase/Includes";
import GreaterThanOrEqual from "Common/Types/BaseDatabase/GreaterThanOrEqual";
import Query from "Common/Types/BaseDatabase/Query";
import AuditLogAction from "Common/Types/AuditLog/AuditLogAction";
import UserType from "Common/Types/UserType";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import type { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import { getAuditLogResourceTypeSpellings } from "Common/Utils/AuditLog/AuditLogResourceTypes";
import {
  getKeptSingularName,
  getScreenSingularName,
} from "Common/Utils/ModelApiName";
import { getNameInitials } from "Common/Utils/NameInitials";
import { translationKey, Translator } from "Common/Types/Translator";
import {
  WorkflowRunAs,
  readWorkflowRunAs,
} from "Common/Types/Workflow/WorkflowRunAs";
import type { WorkflowRunRanAs } from "Common/UI/Components/Workflow/WorkflowRunRanAs";
import PageMap from "../../Utils/PageMap";

/*
 * The pure half of AuditLogsTable: how each resource type is drawn and where
 * its entries link to, and which rows a table instance asks for. Kept free of
 * RouteMap, Navigation and Common/UI/Config - all three read `window` at
 * module load - so plain-node tests can import it.
 */

export interface ResourceMeta {
  icon: IconProp;
  color: string;
  bgColor: string;
  viewRoute?: PageMap | undefined;
  /*
   * Which id fills the view route's :modelId. "resource" (the default) opens
   * the resource the entry changed. "root" opens the page of the resource the
   * entry rolls up to: an SLO burn-rate rule has no page of its own, only a
   * tab on its SLO.
   */
  viewRouteModelId?: "resource" | "root" | undefined;
  /*
   * A page of the resource's own that sits under its root: :modelId is the
   * root, :subModelId the resource (an SLO monitor rule's page is
   * <sloId>/monitor-rules/<ruleId>). Preferred over viewRoute while the
   * resource exists; a delete entry, or one that cannot name its root, falls
   * back to viewRoute.
   */
  childViewRoute?: PageMap | undefined;
  /*
   * What the resource type is called on screen, when the type an entry is
   * stored under is a name the model kept after it was renamed (#6817:
   * entries about an On-Call Schedule are stored as "On-Call Policy
   * Schedule", as they always were). Left out, a kept name is called what
   * its model is called now (getScreenSingularName), and any other type is
   * its own name.
   */
  label?: string | undefined;
}

export const RESOURCE_META: { [key: string]: ResourceMeta } = {
  Monitor: {
    icon: IconProp.AltGlobe,
    color: "text-blue-600",
    bgColor: "bg-blue-50 border-blue-100",
    viewRoute: PageMap.MONITOR_VIEW,
  },
  "Monitor Group": {
    icon: IconProp.Folder,
    color: "text-blue-700",
    bgColor: "bg-blue-50 border-blue-100",
    viewRoute: PageMap.MONITOR_GROUP_VIEW,
  },
  Incident: {
    icon: IconProp.Alert,
    color: "text-red-600",
    bgColor: "bg-red-50 border-red-100",
    viewRoute: PageMap.INCIDENT_VIEW,
  },
  "Incident Episode": {
    icon: IconProp.Alert,
    color: "text-red-700",
    bgColor: "bg-red-50 border-red-100",
    viewRoute: PageMap.INCIDENT_EPISODE_VIEW,
  },
  Alert: {
    icon: IconProp.Bell,
    color: "text-orange-600",
    bgColor: "bg-orange-50 border-orange-100",
    viewRoute: PageMap.ALERT_VIEW,
  },
  "Alert Episode": {
    icon: IconProp.Bell,
    color: "text-orange-700",
    bgColor: "bg-orange-50 border-orange-100",
    viewRoute: PageMap.ALERT_EPISODE_VIEW,
  },
  "Status Page": {
    icon: IconProp.Window,
    color: "text-indigo-600",
    bgColor: "bg-indigo-50 border-indigo-100",
    viewRoute: PageMap.STATUS_PAGE_VIEW,
  },
  "Scheduled Maintenance Event": {
    label: "Maintenance Event",
    icon: IconProp.Clock,
    color: "text-yellow-700",
    bgColor: "bg-yellow-50 border-yellow-100",
    viewRoute: PageMap.SCHEDULED_MAINTENANCE_VIEW,
  },
  "On-Call Policy": {
    icon: IconProp.Call,
    color: "text-purple-600",
    bgColor: "bg-purple-50 border-purple-100",
    viewRoute: PageMap.ON_CALL_DUTY_POLICY_VIEW,
  },
  "On-Call Policy Schedule": {
    label: "On-Call Schedule",
    icon: IconProp.Calendar,
    color: "text-purple-700",
    bgColor: "bg-purple-50 border-purple-100",
    viewRoute: PageMap.ON_CALL_DUTY_SCHEDULE_VIEW,
  },
  "Incoming Call Policy": {
    icon: IconProp.Call,
    color: "text-purple-700",
    bgColor: "bg-purple-50 border-purple-100",
    viewRoute: PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW,
  },
  Service: {
    icon: IconProp.SquareStack,
    color: "text-fuchsia-700",
    bgColor: "bg-fuchsia-50 border-fuchsia-100",
    viewRoute: PageMap.SERVICE_VIEW,
  },
  /*
   * An SLO and the rows it owns share one colour, so on the project-wide log
   * a rule or owner change visibly belongs with its SLO's own entries.
   */
  "Service Level Objective": {
    icon: IconProp.Gauge,
    color: "text-emerald-600",
    bgColor: "bg-emerald-50 border-emerald-100",
    viewRoute: PageMap.SLO_VIEW,
  },
  "SLO Burn Rate Rule": {
    icon: IconProp.Fire,
    color: "text-emerald-700",
    bgColor: "bg-emerald-50 border-emerald-100",
    viewRoute: PageMap.SLO_VIEW_BURN_RATE_RULES,
    viewRouteModelId: "root",
  },
  // A tier is edited in place on its SLO's Error Budget Policy page.
  "SLO Error Budget Policy Tier": {
    icon: IconProp.Scale,
    color: "text-emerald-700",
    bgColor: "bg-emerald-50 border-emerald-100",
    viewRoute: PageMap.SLO_VIEW_ERROR_BUDGET_POLICY,
    viewRouteModelId: "root",
  },
  /*
   * A monitor rule has a page of its own under its SLO. Its SLO's Monitor
   * Rules tab stays the fallback: a deleted rule's page is gone, the tab is
   * not.
   */
  "SLO Monitor Rule": {
    icon: IconProp.Filter,
    color: "text-emerald-700",
    bgColor: "bg-emerald-50 border-emerald-100",
    viewRoute: PageMap.SLO_VIEW_MONITOR_RULES,
    viewRouteModelId: "root",
    childViewRoute: PageMap.SLO_VIEW_MONITOR_RULE_VIEW,
  },
  "Service Level Objective User Owner": {
    icon: IconProp.User,
    color: "text-emerald-700",
    bgColor: "bg-emerald-50 border-emerald-100",
    viewRoute: PageMap.SLO_VIEW_OWNERS,
    viewRouteModelId: "root",
  },
  "Service Level Objective Team Owner": {
    icon: IconProp.Team,
    color: "text-emerald-700",
    bgColor: "bg-emerald-50 border-emerald-100",
    viewRoute: PageMap.SLO_VIEW_OWNERS,
    viewRouteModelId: "root",
  },
  Runbook: {
    icon: IconProp.BookOpen,
    color: "text-amber-700",
    bgColor: "bg-amber-50 border-amber-100",
    viewRoute: PageMap.RUNBOOK_VIEW,
  },
  Dashboard: {
    icon: IconProp.Window,
    color: "text-indigo-700",
    bgColor: "bg-indigo-50 border-indigo-100",
    viewRoute: PageMap.DASHBOARD_VIEW,
  },
  Host: {
    icon: IconProp.Server,
    color: "text-teal-700",
    bgColor: "bg-teal-50 border-teal-100",
    viewRoute: PageMap.HOST_VIEW,
  },
  "Docker Host": {
    icon: IconProp.Cube,
    color: "text-cyan-700",
    bgColor: "bg-cyan-50 border-cyan-100",
    viewRoute: PageMap.DOCKER_HOST_VIEW,
  },
  "Kubernetes Cluster": {
    icon: IconProp.Cube,
    color: "text-blue-700",
    bgColor: "bg-blue-50 border-blue-100",
    viewRoute: PageMap.KUBERNETES_CLUSTER_VIEW,
  },
  "API Key": {
    icon: IconProp.Key,
    color: "text-violet-600",
    bgColor: "bg-violet-50 border-violet-100",
  },
  /*
   * A member connecting or revoking an MCP client (McpOAuthGrant). No view
   * route: connected clients are a table on Settings -> MCP Server, not a
   * page each.
   */
  "MCP Client Authorization": {
    icon: IconProp.Terminal,
    color: "text-violet-600",
    bgColor: "bg-violet-50 border-violet-100",
  },
  /*
   * A person's session (issue #6762): who signed in, signed out, and whose
   * session timed out or was revoked, named by the device it signed in
   * from. No view route: a session is not a page.
   */
  [AUDIT_LOG_SESSION_RESOURCE_TYPE]: {
    icon: IconProp.ComputerDesktop,
    color: "text-slate-700",
    bgColor: "bg-slate-50 border-slate-200",
  },
  /*
   * A sign-in that failed (issue #6788), named by the device it came from.
   * No view route: an attempt is not a page.
   */
  [AUDIT_LOG_SIGN_IN_ATTEMPT_RESOURCE_TYPE]: {
    icon: IconProp.ShieldExclamation,
    color: "text-orange-600",
    bgColor: "bg-orange-50 border-orange-100",
  },
  /*
   * A private status page's reader's session (issue #6790), named by the
   * device it signed in from. It has no page, so it opens its status page.
   */
  [AUDIT_LOG_STATUS_PAGE_SESSION_RESOURCE_TYPE]: {
    icon: IconProp.ComputerDesktop,
    color: "text-slate-700",
    bgColor: "bg-slate-50 border-slate-200",
  },
  Label: {
    icon: IconProp.Label,
    color: "text-pink-600",
    bgColor: "bg-pink-50 border-pink-100",
  },
  Team: {
    icon: IconProp.Team,
    color: "text-cyan-700",
    bgColor: "bg-cyan-50 border-cyan-100",
    viewRoute: PageMap.TEAM_VIEW,
  },
  // A custom role, and what rolls up to it: the permissions it gives (#10293).
  "Custom Role": {
    icon: IconProp.Identification,
    color: "text-violet-700",
    bgColor: "bg-violet-50 border-violet-100",
    viewRoute: PageMap.TEAM_ROLE_VIEW,
  },
  Probe: {
    icon: IconProp.Signal,
    color: "text-emerald-700",
    bgColor: "bg-emerald-50 border-emerald-100",
    viewRoute: PageMap.MONITORS_SETTINGS_PROBE_VIEW,
  },
  Workflow: {
    icon: IconProp.Workflow,
    color: "text-slate-700",
    bgColor: "bg-slate-50 border-slate-200",
    viewRoute: PageMap.WORKFLOW_VIEW,
  },
  // The Queues product (MessageQueue).
  Queue: {
    icon: IconProp.QueueList,
    color: "text-amber-700",
    bgColor: "bg-amber-50 border-amber-100",
    viewRoute: PageMap.MESSAGE_QUEUE_VIEW,
  },
  // The Databases product (DatabaseServer).
  Database: {
    icon: IconProp.Database,
    color: "text-sky-700",
    bgColor: "bg-sky-50 border-sky-100",
    viewRoute: PageMap.DATABASE_SERVER_VIEW,
  },
  "RUM Application": {
    icon: IconProp.Globe,
    color: "text-rose-700",
    bgColor: "bg-rose-50 border-rose-100",
    viewRoute: PageMap.RUM_APPLICATION_VIEW,
  },
  "Podman Host": {
    icon: IconProp.Cube,
    color: "text-violet-700",
    bgColor: "bg-violet-50 border-violet-100",
    viewRoute: PageMap.PODMAN_HOST_VIEW,
  },
  "DockerSwarm Cluster": {
    icon: IconProp.Cube,
    color: "text-cyan-700",
    bgColor: "bg-cyan-50 border-cyan-100",
    viewRoute: PageMap.DOCKER_SWARM_CLUSTER_VIEW,
  },
  "Proxmox Cluster": {
    icon: IconProp.Server,
    color: "text-orange-700",
    bgColor: "bg-orange-50 border-orange-100",
    viewRoute: PageMap.PROXMOX_CLUSTER_VIEW,
  },
  "Ceph Cluster": {
    icon: IconProp.Database,
    color: "text-red-700",
    bgColor: "bg-red-50 border-red-100",
    viewRoute: PageMap.CEPH_CLUSTER_VIEW,
  },
  "Storage Array": {
    icon: IconProp.Database,
    color: "text-slate-700",
    bgColor: "bg-slate-50 border-slate-200",
    viewRoute: PageMap.STORAGE_ARRAY_VIEW,
  },
  "IoT Fleet": {
    icon: IconProp.Signal,
    color: "text-teal-700",
    bgColor: "bg-teal-50 border-teal-100",
    viewRoute: PageMap.IOT_FLEET_VIEW,
  },
  "OpenStack Cloud": {
    icon: IconProp.Cloud,
    color: "text-red-700",
    bgColor: "bg-red-50 border-red-100",
    viewRoute: PageMap.OPENSTACK_CLOUD_VIEW,
  },
  vCenter: {
    icon: IconProp.Server,
    color: "text-emerald-700",
    bgColor: "bg-emerald-50 border-emerald-100",
    viewRoute: PageMap.VMWARE_VCENTER_VIEW,
  },
  "XCP-ng Pool": {
    icon: IconProp.XcpNg,
    color: "text-fuchsia-700",
    bgColor: "bg-fuchsia-50 border-fuchsia-100",
    viewRoute: PageMap.XCP_NG_POOL_VIEW,
  },
  "Inventory Item": {
    icon: IconProp.Cube,
    color: "text-gray-700",
    bgColor: "bg-gray-50 border-gray-200",
    viewRoute: PageMap.INVENTORY_VIEW,
  },
  "Security Case": {
    icon: IconProp.ShieldCheck,
    color: "text-red-700",
    bgColor: "bg-red-50 border-red-100",
    viewRoute: PageMap.SECURITY_CASE_VIEW,
  },
  /*
   * The resources that gained an Audit Logs page after the Queues (issue
   * #6246), each drawn with its own model's icon.
   */
  "Network Device": {
    icon: IconProp.Signal,
    color: "text-cyan-600",
    bgColor: "bg-cyan-50 border-cyan-100",
    viewRoute: PageMap.NETWORK_DEVICE_VIEW,
  },
  "Network Site": {
    icon: IconProp.BuildingOffice,
    color: "text-cyan-800",
    bgColor: "bg-cyan-50 border-cyan-100",
    viewRoute: PageMap.NETWORK_SITE_VIEW,
  },
  Form: {
    icon: IconProp.ClipboardDocumentList,
    color: "text-teal-600",
    bgColor: "bg-teal-50 border-teal-100",
    viewRoute: PageMap.FORM_VIEW,
  },
  "Cloud Account": {
    icon: IconProp.Cloud,
    color: "text-sky-600",
    bgColor: "bg-sky-50 border-sky-100",
    viewRoute: PageMap.CLOUD_ACCOUNT_VIEW,
  },
  /*
   * A resource in a cloud account, or an environment in App Platforms: the
   * same table. An environment's link opens …/cloud/:id, which forwards it
   * to its page in App Platforms (Utils/CloudResourceViewPages).
   */
  "Cloud Resource": {
    icon: IconProp.Cloud,
    color: "text-sky-700",
    bgColor: "bg-sky-50 border-sky-100",
    viewRoute: PageMap.CLOUD_RESOURCE_VIEW,
  },
  "Serverless Function": {
    icon: IconProp.Bolt,
    color: "text-yellow-600",
    bgColor: "bg-yellow-50 border-yellow-100",
    viewRoute: PageMap.SERVERLESS_FUNCTION_VIEW,
  },
  /*
   * Data Observability's tables (DataAsset), pipelines and data products.
   */
  "Data Asset": {
    icon: IconProp.TableCells,
    color: "text-violet-700",
    bgColor: "bg-violet-50 border-violet-100",
    viewRoute: PageMap.DATA_OBSERVABILITY_TABLE_VIEW,
  },
  "Data Pipeline": {
    icon: IconProp.Workflow,
    color: "text-violet-600",
    bgColor: "bg-violet-50 border-violet-100",
    viewRoute: PageMap.DATA_OBSERVABILITY_PIPELINE_VIEW,
  },
  "Data Product": {
    icon: IconProp.Layers,
    color: "text-violet-800",
    bgColor: "bg-violet-50 border-violet-100",
    viewRoute: PageMap.DATA_OBSERVABILITY_DATA_PRODUCT_VIEW,
  },
  /*
   * An exception (TelemetryException): who resolved, archived, assigned or
   * merged it.
   */
  Exception: {
    icon: IconProp.Error,
    color: "text-red-600",
    bgColor: "bg-red-50 border-red-100",
    viewRoute: PageMap.EXCEPTIONS_VIEW,
  },
  /*
   * Data Security's stores and the issues its checks open.
   */
  "Data Store": {
    icon: IconProp.Database,
    color: "text-rose-600",
    bgColor: "bg-rose-50 border-rose-100",
    viewRoute: PageMap.DATA_SECURITY_STORE_VIEW,
  },
  "Data Security Issue": {
    icon: IconProp.ShieldExclamation,
    color: "text-rose-700",
    bgColor: "bg-rose-50 border-rose-100",
    viewRoute: PageMap.DATA_SECURITY_ISSUE_VIEW,
  },
  "Code Repository": {
    icon: IconProp.Code,
    color: "text-gray-800",
    bgColor: "bg-gray-50 border-gray-200",
    viewRoute: PageMap.CODE_REPOSITORY_VIEW,
  },
  "Status Page Announcement": {
    icon: IconProp.Announcement,
    color: "text-indigo-600",
    bgColor: "bg-indigo-50 border-indigo-100",
    viewRoute: PageMap.ANNOUNCEMENT_VIEW,
  },
};

export const DEFAULT_RESOURCE_META: ResourceMeta = {
  icon: IconProp.Cube,
  color: "text-gray-600",
  bgColor: "bg-gray-50 border-gray-200",
};

/*
 * How an entry's type is drawn. RESOURCE_META knows a renamed type by the
 * name it is stored under (the kept name), so an entry stored under its
 * name on screen is drawn - and links - as the others of its type are.
 */
export const getResourceMeta: (type: string | undefined) => ResourceMeta = (
  type: string | undefined,
): ResourceMeta => {
  if (!type) {
    return DEFAULT_RESOURCE_META;
  }
  return (
    RESOURCE_META[type] ||
    RESOURCE_META[getKeptSingularName(type)] ||
    DEFAULT_RESOURCE_META
  );
};

/*
 * The resource type an entry shows: what the thing is called now, though
 * the entry keeps the type it was stored under (ResourceMeta's label). The
 * same words whichever of its names the entry was stored under.
 */
export const getResourceTypeLabel: (type: string | undefined) => string = (
  type: string | undefined,
): string => {
  if (!type) {
    return "Resource";
  }

  const keptType: string = getKeptSingularName(type);

  return RESOURCE_META[keptType]?.label || getScreenSingularName(keptType);
};

/*
 * THE RESOURCE TYPE FILTER'S CHOICES (#7580): the types the entries are
 * about, each once, by the name the product shows today.
 *
 * The audit log stores a renamed model's entries under the name it kept
 * (an On-Call Schedule's as "On-Call Policy Schedule"), and the Resource
 * column shows them by today's name. A free-text filter on the stored
 * value found nothing for "On-Call Schedule", so the filter offers the
 * types instead, each:
 *
 *   - labelled as the rows draw the type (getResourceTypeLabel), a key of
 *     the Dashboard's locales, so the menu, its chip and the rows read the
 *     same words in the reader's language;
 *   - valued by its kept name, so the filter asks for the entries as they
 *     are stored, and the server finds those stored under either name
 *     (Common/Utils/AuditLog/AuditLogResourceTypes);
 *   - with its other name as an alias, so typing the old name in the
 *     menu's search still finds it;
 *   - once, though entries were stored under both of its names.
 *
 * Read from `types`, the stored values the page's entries carry (empty
 * ones left out). `compareLabels` orders them as the reader reads their
 * labels; left out, by the English.
 */
export const getResourceTypeFilterOptions: (
  types: ReadonlyArray<string | null | undefined>,
  compareLabels?: (first: string, second: string) => number,
) => Array<DropdownOption> = (
  types: ReadonlyArray<string | null | undefined>,
  compareLabels?: (first: string, second: string) => number,
): Array<DropdownOption> => {
  const options: Array<DropdownOption> = [];
  const seen: Set<string> = new Set<string>();

  for (const type of types) {
    const storedType: string = (type || "").trim();

    if (!storedType) {
      continue;
    }

    const keptType: string = getKeptSingularName(storedType);

    if (seen.has(keptType)) {
      continue;
    }

    seen.add(keptType);

    const aliases: Array<string> = getAuditLogResourceTypeSpellings(
      keptType,
    ).filter((spelling: string): boolean => {
      return spelling !== keptType;
    });

    options.push({
      label: getResourceTypeLabel(keptType),
      value: keptType,
      ...(aliases.length > 0 ? { aliases: aliases } : {}),
      // OneUptime's own words for the type: looked up in the reader's language.
      isUserContent: false,
    });
  }

  const compare: (first: string, second: string) => number =
    compareLabels ||
    ((first: string, second: string): number => {
      return first.localeCompare(second);
    });

  return options.sort(
    (first: DropdownOption, second: DropdownOption): number => {
      return compare(first.label, second.label);
    },
  );
};

/*
 * The person's initials, as their avatar draws them everywhere else
 * (Utils/NameInitials): read from the words of their name, or of their
 * address when they have no name - never a bracket ("(bot) Release
 * Manager" was "(R"; it is RM), and an address by its local part's words
 * (jane.doe@acme-commerce.example is JD, not J).
 */
export const getActorInitials: (name: string | undefined) => string = (
  name: string | undefined,
): string => {
  return getNameInitials(name);
};

export interface ActorCredentialInput {
  userType?: string | undefined;
  apiKeyName?: string | undefined;
  mcpClientName?: string | undefined;
}

/*
 * What a PERSON's change was made through, when it was not their own hands at
 * the dashboard: "via Claude Code" for an MCP client they connected with
 * OAuth, "via Master API Key" for the instance master key (which acts as the
 * master admin user). Null for an ordinary dashboard change.
 *
 * Also null for a project API key or a workflow step. Neither entry has a
 * person behind it - the key, or the workflow, IS the actor, and is shown as
 * one - so there is no "via" to add.
 *
 * In the reader's language when handed their translator (#8319): one
 * sentence each, the client's or the key's name drawn as it was recorded.
 * Without one, English, as the server and a plain-node test read it.
 */
export const getActorCredentialLabel: (
  entry: ActorCredentialInput,
  translator?: Translator | undefined,
) => string | null = (
  entry: ActorCredentialInput,
  translator?: Translator | undefined,
): string | null => {
  if (entry.userType === "API" || entry.userType === "Workflow") {
    return null;
  }

  if (entry.mcpClientName) {
    return translator
      ? translator.translateTemplate("via {{name}} (MCP client)", {
          name: entry.mcpClientName,
        })
      : `via ${entry.mcpClientName} (MCP client)`;
  }

  if (entry.apiKeyName) {
    return translator
      ? translator.translateTemplate("via {{name}}", {
          name: entry.apiKeyName,
        })
      : `via ${entry.apiKeyName}`;
  }

  return null;
};

/*
 * The words a person's entry says they acted as, under their name, by the
 * actor type the entry stored (UserType, or "System" for OneUptime acting on
 * its own): keys of the locales, so the line reads in the reader's language
 * (#8319). It printed the stored value, "MasterAdmin" among them.
 */
export const AUDIT_LOG_ACTOR_TYPE_LABELS: Readonly<Record<string, string>> = {
  User: translationKey("User"),
  MasterAdmin: translationKey("Master Admin"),
  System: translationKey("System"),
  // A private status page's reader (issue #6790): no OneUptime user.
  [AUDIT_LOG_STATUS_PAGE_READER_ACTOR_TYPE]: translationKey(
    "Status Page Private User",
  ),
};

/*
 * What a person's entry says they acted as: the words for its stored actor
 * type, "User" when it stored none, and a type these do not know as it was
 * stored.
 */
export const getActorTypeLabel: (userType: string | undefined) => string = (
  userType: string | undefined,
): string => {
  if (!userType) {
    return AUDIT_LOG_ACTOR_TYPE_LABELS["User"]!;
  }

  return AUDIT_LOG_ACTOR_TYPE_LABELS[userType] || userType;
};

/*
 * WHAT A WORKFLOW'S STEP RAN AS, AS ITS ENTRY RECORDED IT (#9766): Default,
 * Project Owner or a custom role by its name then, and - for the last two -
 * whose permissions, a person's or a project API key's (#9765). Null for an
 * entry that recorded none: no workflow made it, or it was recorded before
 * entries said it - never read as Default, which it may not have been.
 */
export const getAuditLogWorkflowRanAs: (
  entry: Pick<
    AuditLog,
    | "workflowRunAs"
    | "workflowRunAsCustomRoleName"
    | "workflowRunAsGiverName"
    | "workflowRunAsGiverApiKeyId"
  >,
) => WorkflowRunRanAs | null = (
  entry: Pick<
    AuditLog,
    | "workflowRunAs"
    | "workflowRunAsCustomRoleName"
    | "workflowRunAsGiverName"
    | "workflowRunAsGiverApiKeyId"
  >,
): WorkflowRunRanAs | null => {
  if (!entry.workflowRunAs) {
    return null;
  }

  const runAs: WorkflowRunAs | null = readWorkflowRunAs(entry.workflowRunAs);

  if (!runAs) {
    return null;
  }

  if (runAs === WorkflowRunAs.Default) {
    return { runAs: runAs };
  }

  return {
    runAs: runAs,
    roleName: entry.workflowRunAsCustomRoleName || null,
    givenBy: entry.workflowRunAsGiverName || null,
    isGivenByApiKey: Boolean(entry.workflowRunAsGiverApiKeyId),
  };
};

/*
 * The Workflow Ran As filter's choices: what a workflow's step can run as,
 * by its name, valued as entries store it.
 */
export const AUDIT_LOG_WORKFLOW_RAN_AS_FILTER_OPTIONS: Array<DropdownOption> = [
  { label: translationKey("Default"), value: WorkflowRunAs.Default },
  {
    label: translationKey("Project Owner"),
    value: WorkflowRunAs.ProjectOwner,
  },
  { label: translationKey("Custom Role"), value: WorkflowRunAs.CustomRole },
];

export const AUDIT_LOG_USER_TYPE_FILTER_OPTIONS: Array<DropdownOption> = [
  { label: translationKey("User"), value: UserType.User },
  { label: translationKey("Master Admin"), value: UserType.MasterAdmin },
  { label: translationKey("API Key"), value: UserType.API },
  { label: translationKey("Workflow"), value: UserType.Workflow },
  { label: translationKey("System"), value: "System" },
];

export type AuditLogQuickPreset =
  | "all"
  | "auth"
  | "deletes"
  | "api-automation"
  | "last-24h";

export interface AuditLogActorFilter {
  label: string;
  userId?: ObjectID | undefined;
  userEmail?: string | undefined;
  apiKeyId?: ObjectID | undefined;
  workflowId?: ObjectID | undefined;
  userType?: string | undefined;
}

export interface ActorLink {
  page: PageMap;
  modelId?: ObjectID | undefined;
}

export const getActorLink: (
  entry: Pick<AuditLog, "userType" | "userId" | "apiKeyId" | "workflowId">,
) => ActorLink | null = (
  entry: Pick<AuditLog, "userType" | "userId" | "apiKeyId" | "workflowId">,
): ActorLink | null => {
  const userType: string = entry.userType || "System";

  if (userType === "API") {
    if (entry.apiKeyId) {
      return {
        page: PageMap.SETTINGS_APIKEY_VIEW,
        modelId: entry.apiKeyId,
      };
    }
    return null;
  }

  if (userType === "Workflow") {
    if (entry.workflowId) {
      return {
        page: PageMap.WORKFLOW_VIEW,
        modelId: entry.workflowId,
      };
    }
    return null;
  }

  if (entry.userId) {
    return {
      page: PageMap.USER_VIEW,
      modelId: entry.userId,
    };
  }

  return null;
};

export const getActorCredentialLink: (
  entry: Pick<AuditLog, "userType" | "mcpClientName">,
) => ActorLink | null = (
  entry: Pick<AuditLog, "userType" | "mcpClientName">,
): ActorLink | null => {
  if (entry.userType === "API" || entry.userType === "Workflow") {
    return null;
  }

  if (entry.mcpClientName) {
    return {
      page: PageMap.SETTINGS_MCP_SERVER,
    };
  }

  return null;
};

export const buildActorFilterFromEntry: (
  entry: Pick<
    AuditLog,
    | "userType"
    | "userId"
    | "userName"
    | "userEmail"
    | "apiKeyId"
    | "apiKeyName"
    | "workflowId"
    | "workflowName"
  >,
  fallbackLabel: string,
) => AuditLogActorFilter = (
  entry: Pick<
    AuditLog,
    | "userType"
    | "userId"
    | "userName"
    | "userEmail"
    | "apiKeyId"
    | "apiKeyName"
    | "workflowId"
    | "workflowName"
  >,
  fallbackLabel: string,
): AuditLogActorFilter => {
  const userType: string = entry.userType || "System";

  if (userType === "API") {
    return {
      label: entry.apiKeyName || fallbackLabel,
      ...(entry.apiKeyId
        ? { apiKeyId: entry.apiKeyId }
        : { userType: UserType.API }),
    };
  }

  if (userType === "Workflow") {
    return {
      label: entry.workflowName || fallbackLabel,
      ...(entry.workflowId
        ? { workflowId: entry.workflowId }
        : { userType: UserType.Workflow }),
    };
  }

  const isSystem: boolean =
    userType === "System" &&
    !entry.userEmail &&
    !entry.userName &&
    !entry.apiKeyName;

  if (isSystem) {
    return {
      label: fallbackLabel,
      userType: "System",
    };
  }

  return {
    label: entry.userName || entry.userEmail || fallbackLabel,
    ...(entry.userId
      ? { userId: entry.userId }
      : entry.userEmail
        ? { userEmail: entry.userEmail }
        : { userType: userType }),
  };
};

const AUTH_SESSION_ACTIONS: Array<string> = [
  AuditLogAction.SignIn,
  AuditLogAction.SignInFailed,
  AuditLogAction.SignOut,
  AuditLogAction.SessionTimeout,
  AuditLogAction.SessionRevoked,
];

export const applyAuditLogPresetAndActorFilter: (data: {
  baseQuery: Query<AuditLog>;
  preset: AuditLogQuickPreset;
  presetSince?: Date | undefined;
  actorFilter?: AuditLogActorFilter | null | undefined;
}) => Query<AuditLog> = (data: {
  baseQuery: Query<AuditLog>;
  preset: AuditLogQuickPreset;
  presetSince?: Date | undefined;
  actorFilter?: AuditLogActorFilter | null | undefined;
}): Query<AuditLog> => {
  if (data.preset === "all" && !data.actorFilter) {
    return data.baseQuery;
  }

  const nextQuery: Query<AuditLog> = { ...data.baseQuery };

  if (data.preset === "auth") {
    nextQuery.action = new Includes(AUTH_SESSION_ACTIONS) as never;
  } else if (data.preset === "deletes") {
    nextQuery.action = AuditLogAction.Delete;
  } else if (data.preset === "api-automation") {
    nextQuery.userType = new Includes([
      UserType.API,
      UserType.Workflow,
      "System",
    ]) as never;
  } else if (data.preset === "last-24h") {
    const since: Date =
      data.presetSince || OneUptimeDate.addRemoveHours(new Date(), -24);
    nextQuery.createdAt = new GreaterThanOrEqual(since) as never;
  }

  if (data.actorFilter) {
    if (data.actorFilter.userId) {
      nextQuery.userId = data.actorFilter.userId;
    } else if (data.actorFilter.userEmail) {
      nextQuery.userEmail = data.actorFilter.userEmail;
    } else if (data.actorFilter.apiKeyId) {
      nextQuery.apiKeyId = data.actorFilter.apiKeyId;
    } else if (data.actorFilter.workflowId) {
      nextQuery.workflowId = data.actorFilter.workflowId;
    } else if (data.actorFilter.userType) {
      nextQuery.userType = data.actorFilter.userType;
    }
  }

  return nextQuery;
};

const CSV_FORMULA_PREFIX: RegExp = /^[=+\-@\t\r]/;

const escapeCsvCell: (value: string) => string = (value: string): string => {
  const safe: string = CSV_FORMULA_PREFIX.test(value) ? `'${value}` : value;

  if (
    safe.includes('"') ||
    safe.includes(",") ||
    safe.includes("\n") ||
    safe.includes("\r")
  ) {
    return `"${safe.replace(/"/g, '""')}"`;
  }

  return safe;
};

export const serializeAuditLogEntry: (entry: AuditLog) => JSONObject = (
  entry: AuditLog,
): JSONObject => {
  return {
    id: entry.id?.toString() || null,
    createdAt: entry.createdAt
      ? OneUptimeDate.toString(new Date(entry.createdAt))
      : null,
    action: entry.action || null,
    resourceType: entry.resourceType || null,
    resourceId: entry.resourceId?.toString() || null,
    resourceName: entry.resourceName || null,
    userType: entry.userType || "System",
    userId: entry.userId?.toString() || null,
    userName: entry.userName || null,
    userEmail: entry.userEmail || null,
    apiKeyId: entry.apiKeyId?.toString() || null,
    apiKeyName: entry.apiKeyName || null,
    workflowId: entry.workflowId?.toString() || null,
    workflowName: entry.workflowName || null,
    mcpClientName: entry.mcpClientName || null,
    changes: entry.changes || [],
  };
};

export const formatAuditLogsAsCsv: (
  items: ReadonlyArray<AuditLog>,
) => string = (items: ReadonlyArray<AuditLog>): string => {
  const headers: Array<string> = [
    "Timestamp",
    "Action",
    "Resource Type",
    "Resource Name",
    "Resource ID",
    "Actor Type",
    "Actor",
    "User Email",
    "Changes",
  ];

  const rows: Array<string> = [headers.join(",")];

  for (const item of items) {
    const actor: string =
      item.userType === "API"
        ? item.apiKeyName || "API Key"
        : item.userType === "Workflow"
          ? item.workflowName || "Workflow"
          : item.userName || item.userEmail || item.userType || "System";

    const cells: Array<string> = [
      item.createdAt ? OneUptimeDate.toString(new Date(item.createdAt)) : "",
      item.action || "",
      item.resourceType || "",
      item.resourceName || "",
      item.resourceId?.toString() || "",
      item.userType || "System",
      actor,
      item.userEmail || "",
      Array.isArray(item.changes) ? JSON.stringify(item.changes) : "",
    ];

    rows.push(cells.map(escapeCsvCell).join(","));
  }

  return rows.join("\n");
};

export const formatAuditLogsAsJson: (
  items: ReadonlyArray<AuditLog>,
) => string = (items: ReadonlyArray<AuditLog>): string => {
  return JSON.stringify(items.map(serializeAuditLogEntry), null, 2);
};

export interface AuditLogsQueryOptions {
  projectId: ObjectID | null;
  resourceType?: string | undefined;
  /*
   * Entries about any of these types: a product's rules, each kind its own
   * type (Alerts > Rules > Audit Logs, #10290). resourceType, when given,
   * wins.
   */
  resourceTypes?: ReadonlyArray<string> | undefined;
  resourceId?: ObjectID | undefined;
  rootResourceId?: ObjectID | undefined;
}

/*
 * Every filter that is given is combined with AND. A page that shows a
 * resource together with its children passes rootResourceId alone: a child's
 * entries carry the child's own resourceType and resourceId, so adding either
 * would filter the children straight back out.
 */
export const getAuditLogsQuery: (
  options: AuditLogsQueryOptions,
) => Query<AuditLog> = (options: AuditLogsQueryOptions): Query<AuditLog> => {
  const query: Query<AuditLog> = {};

  if (options.projectId) {
    query.projectId = options.projectId;
  }

  if (options.resourceType) {
    query.resourceType = options.resourceType;
  } else if (options.resourceTypes && options.resourceTypes.length > 0) {
    /*
     * Each type by every name it is stored under: the server reads a list
     * of types so (withAuditLogResourceTypeSpellings).
     */
    query.resourceType = new Includes([...options.resourceTypes]) as never;
  }

  if (options.resourceId) {
    query.resourceId = options.resourceId;
  }

  if (options.rootResourceId) {
    query.rootResourceId = options.rootResourceId;
  }

  return query;
};

export interface ResourceLinkInput {
  meta: ResourceMeta;
  action: string | undefined;
  resourceId: ObjectID | undefined;
  rootResourceId: ObjectID | undefined;
  /*
   * How the resource the entry rolls up to is drawn: a row that has no page
   * of its own - a queue's owner, a status page's domain, a workflow's
   * variable - opens its resource's page instead.
   */
  rootMeta?: ResourceMeta | undefined;
}

type GetParentResourceIdFunction = (data: ResourceLinkInput) => ObjectID | null;

/*
 * The parent a child entry rolls up to, or null when the entry cannot name
 * one. A root pointer equal to the entry's own id is not a parent: the
 * AuditLog root backfill files every row that had no pointer under itself,
 * so a child row written while its parent could not be read comes back
 * rooted at the child - and <ruleId>/monitor-rules is a page that does not
 * exist.
 */
const getParentResourceId: GetParentResourceIdFunction = (
  data: ResourceLinkInput,
): ObjectID | null => {
  if (!data.rootResourceId) {
    return null;
  }

  if (
    data.resourceId &&
    data.rootResourceId.toString() === data.resourceId.toString()
  ) {
    return null;
  }

  return data.rootResourceId;
};

type GetResourceLinkModelIdFunction = (
  data: ResourceLinkInput,
) => ObjectID | null;

/*
 * The id an entry's viewRoute link opens, or null when it has nowhere to go.
 */
export const getResourceLinkModelId: GetResourceLinkModelIdFunction = (
  data: ResourceLinkInput,
): ObjectID | null => {
  if (!data.meta.viewRoute) {
    return null;
  }

  if (data.meta.viewRouteModelId === "root") {
    /*
     * The page is a tab on the parent, which outlives the child: a deleted
     * rule's entry still opens the SLO it belonged to.
     */
    return getParentResourceId(data);
  }

  // A deleted resource has no page left to open.
  if (data.action === "Delete") {
    return null;
  }

  return data.resourceId || null;
};

export interface ResourceLink {
  page: PageMap;
  modelId: ObjectID;
  // Set only for a childViewRoute link: the resource under its root.
  subModelId?: ObjectID | undefined;
}

type GetResourceLinkFunction = (data: ResourceLinkInput) => ResourceLink | null;

/*
 * The page an entry's resource name links to, or null when it has nowhere to
 * go. A child with a page of its own opens that page, which needs both ids;
 * once the child is deleted its page is gone, so the entry opens the tab on
 * its parent that listed it instead.
 */
export const getResourceLink: GetResourceLinkFunction = (
  data: ResourceLinkInput,
): ResourceLink | null => {
  const parentResourceId: ObjectID | null = getParentResourceId(data);

  if (
    data.meta.childViewRoute &&
    data.action !== "Delete" &&
    data.resourceId &&
    parentResourceId
  ) {
    return {
      page: data.meta.childViewRoute,
      modelId: parentResourceId,
      subModelId: data.resourceId,
    };
  }

  const modelId: ObjectID | null = getResourceLinkModelId(data);

  if (data.meta.viewRoute && modelId) {
    return { page: data.meta.viewRoute, modelId };
  }

  /*
   * No page of its own, but it belongs to a resource that has one: its
   * entry opens that resource - which outlives the row, so a deleted
   * owner's entry still opens the queue it belonged to.
   */
  if (!data.meta.viewRoute && parentResourceId && data.rootMeta?.viewRoute) {
    return { page: data.rootMeta.viewRoute, modelId: parentResourceId };
  }

  return null;
};
