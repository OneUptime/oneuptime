import Project from "./Project";
import CephCluster from "./CephCluster";
import CloudResource from "./CloudResource";
import DataAsset from "./DataAsset";
import DatabaseServer from "./DatabaseServer";
import DataPipeline from "./DataPipeline";
import DataStore from "./DataStore";
import DockerHost from "./DockerHost";
import DockerSwarmCluster from "./DockerSwarmCluster";
import Host from "./Host";
import IoTFleet from "./IoTFleet";
import KubernetesCluster from "./KubernetesCluster";
import Monitor from "./Monitor";
import NetworkDevice from "./NetworkDevice";
import OpenStackCloud from "./OpenStackCloud";
import PodmanHost from "./PodmanHost";
import ProxmoxCluster from "./ProxmoxCluster";
import RumApplication from "./RumApplication";
import ServerlessFunction from "./ServerlessFunction";
import Service from "./Service";
import ServiceLevelObjective from "./ServiceLevelObjective";
import StorageArray from "./StorageArray";
import User from "./User";
import VMwareVCenter from "./VMwareVCenter";
import XcpNgPool from "./XcpNgPool";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import OwnedThrough from "../../Types/Database/AccessControl/OwnedThrough";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import AIInsightType from "../../Types/AI/AIInsightType";
import AIInsightStatus from "../../Types/AI/AIInsightStatus";
import AIInsightSeverity from "../../Types/AI/AIInsightSeverity";
import AIInsightHumanVerdict from "../../Types/AI/AIInsightHumanVerdict";
import AIInsightEvidence from "../../Types/AI/AIInsightEvidence";

/*
 * One preventive finding from the AI's deterministic telemetry sensors
 * (error-log spikes, exception novelty and spikes, trace-latency
 * regressions, week-over-week metric drift). Insights are a quiet inbox:
 * they never page and never open incidents. Rows are written only by the
 * server (empty create/update table permissions) — the scanner creates and
 * refreshes them, and humans act on them through dedicated endpoints
 * (confirm/dismiss/resolve).
 */
@EnableDocumentation()
@TableBillingAccessControl({
  create: PlanType.Growth,
  read: PlanType.Free,
  update: PlanType.Growth,
  delete: PlanType.Free,
})
/*
 * An insight is about a resource, of the kind that resourceType names, or
 * about the project itself: a caller whose grants reach only the resources
 * they own reads the insights about those, and the project's own. Grants and
 * blocks limited to labels follow the resource's labels the same way, and for
 * a table those of its data store. An insight that does not say what it is
 * about is for those who read the whole project.
 */
@OwnedThrough(
  "resourceId",
  [
    Service,
    Monitor,
    NetworkDevice,
    ServiceLevelObjective,
    Host,
    DockerHost,
    PodmanHost,
    KubernetesCluster,
    ProxmoxCluster,
    OpenStackCloud,
    CephCluster,
    StorageArray,
    DockerSwarmCluster,
    VMwareVCenter,
    XcpNgPool,
    IoTFleet,
    ServerlessFunction,
    CloudResource,
    RumApplication,
    DatabaseServer,
    DataStore,
    DataPipeline,
    DataAsset,
  ],
  { kindColumn: "resourceType" },
)
@TenantColumn("projectId")
@CrudApiEndpoint(new Route("/ai-insight"))
// Inbox listing/filtering: the dashboard lists insights by status.
/*
 * Scanner dedupe: each detector emits a stable fingerprint per finding and
 * the store refreshes the existing non-terminal insight with the same
 * (projectId, fingerprint) instead of creating a duplicate. NOT unique —
 * a Resolved insight may be recreated by a recurring signal.
 */
@TableMetadata({
  tableName: "AIInsight",
  singularName: "AI Insight",
  pluralName: "AI Insights",
  icon: IconProp.LightBulb,
  tableDescription:
    "A preventive finding from OneUptime AI's deterministic telemetry sensors — new or spiking exceptions, error-log spikes, trace-latency regressions and metric drift — surfaced in a quiet insights inbox that never pages and never opens incidents.",
  enableRealtimeEventsOn: {
    create: true,
    update: true,
  },
})
@TableAccessControl({
  create: [],
  read: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
  ],
  delete: [Permission.ProjectOwner, Permission.ProjectAdmin],
  update: [],
})
export default class AIInsight extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Entity,
    required: true,
    modelType: Project,
    manyToOneRelationColumn: "projectId",
    title: "Project",
    description: "Project this insight belongs to.",
  })
  public project?: Project = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of the project this insight belongs to.",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(AIInsightType),
    title: "Insight Type",
    description:
      "Which deterministic detector produced this insight: NewException, ExceptionSpike, ErrorLogSpike, TraceLatencyRegression or MetricDrift.",
    canReadOnRelationQuery: true,
  })
  public insightType?: AIInsightType = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(AIInsightStatus),
    title: "Status",
    description:
      "Where the insight stands. Detected is only noted, ActionRequired needs attention and FixOpened has a fix on its way. Resolved and Dismissed are closed: a person closed it, or OneUptime resolved it because it is over.",
    canReadOnRelationQuery: true,
  })
  public status?: AIInsightStatus = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(AIInsightSeverity),
    title: "Severity",
    description:
      "How urgent this insight is (High, Medium or Low), assigned deterministically by the detector.",
    canReadOnRelationQuery: true,
  })
  public severity?: AIInsightSeverity = undefined;

  /*
   * Triage verdict (ExceptionAIClassification values) written by the
   * insight triage runner. Null until triage completes. The automatic
   * fix lane only opens pull requests for insights triaged as
   * code-fault — see InsightScanner / InsightFixRouting.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Classification",
    description:
      "AI triage verdict: code-fault, user-error, expected-denial, infrastructure or unknown. Automatic fix pull requests are only opened for code-fault.",
    canReadOnRelationQuery: true,
  })
  public classification?: string = undefined;

  /*
   * The detector's stable dedupe key for this finding (e.g.
   * "new-exception:<telemetryExceptionId>"). The scanner refreshes the
   * existing non-terminal insight with the same (projectId, fingerprint)
   * instead of creating a duplicate — see the class-level composite index.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.LongText,
    title: "Fingerprint",
    description:
      "The detector's stable dedupe key for this finding. Recurring detections refresh the existing non-terminal insight with the same fingerprint.",
    canReadOnRelationQuery: true,
  })
  public fingerprint?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.LongText,
    title: "Title",
    description: "One-line human-readable summary of the finding.",
    canReadOnRelationQuery: true,
  })
  public title?: string = undefined;

  /*
   * The deterministic evidence rendered as markdown — real counts,
   * baselines and multipliers written by the detector at detect time.
   * Not LLM output.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.VeryLongText,
    title: "Detail (in Markdown)",
    description:
      "The deterministic evidence rendered as markdown: real counts, baselines and multipliers written by the detector at detect time.",
  })
  public detailMarkdown?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "Service Name",
    description:
      "Name of what this insight is about: a service, a host, a cluster, a web application and so on.",
    canReadOnRelationQuery: true,
  })
  public serviceName?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Service ID",
    description: "ID of the service this insight is about.",
  })
  public telemetryServiceId?: ObjectID = undefined;

  /*
   * What this insight is about, whatever its kind. No relation: resourceId
   * points into the table that resourceType names.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    title: "Resource ID",
    description:
      "ID of the resource this insight is about: a service, a host, a web application, a table and so on, or the project itself.",
  })
  public resourceId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    title: "Resource Type",
    description:
      "The kind of the resource this insight is about, such as Service, Host, RumApplication or DataAsset, or Project for the project itself. Empty when that could not be told.",
  })
  public resourceType?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    title: "Data Store ID",
    description:
      "ID of the data store that the table this insight is about is in.",
  })
  public dataStoreId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Telemetry Exception ID",
    description:
      "The telemetry exception behind this insight (for NewException and ExceptionSpike insights).",
  })
  public telemetryExceptionId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Trace ID",
    description:
      "A representative slow trace (for TraceLatencyRegression insights).",
    canReadOnRelationQuery: true,
  })
  public traceId?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "Metric Name",
    description: "The drifting metric's name (for MetricDrift insights).",
    canReadOnRelationQuery: true,
  })
  public metricName?: string = undefined;

  /*
   * The deterministic evidence computed at detect time and stored verbatim
   * (AIInsightEvidence). ClickHouse retention is short — stored
   * evidence must outlive the raw signals it was computed from (the
   * FixPerformance taskContext precedent). Member-readable, unlike
   * AIRun.taskContext: the dashboard renders it directly.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Evidence",
    description:
      "The deterministic evidence computed at detect time: counts, baselines, multipliers and (for latency insights) span-tree findings.",
  })
  public evidence?: AIInsightEvidence = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Date,
    title: "First Seen At",
    description: "When this finding was first detected.",
  })
  public firstSeenAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    update: [],
  })
  @TableColumn({
    volatile: true,
    required: true,
    type: TableColumnType.Date,
    title: "Last Seen At",
    description:
      "When this finding was most recently re-detected by the scanner.",
  })
  public lastSeenAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Number,
    title: "Occurrence Count",
    description:
      "How many scanner ticks have detected this finding. Incremented on each dedupe refresh.",
    isDefaultValueColumn: true,
    defaultValue: 1,
  })
  public occurrenceCount?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Triage AI Run ID",
    description:
      "The budgeted, read-only AI triage run enqueued for this insight (an Investigation AIRun).",
  })
  public triageAiRunId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Fix AI Run ID",
    description:
      "The AI agent fix task queued for this insight (a CodeFix AIRun that opens a pull request, ready for review).",
  })
  public fixAiRunId?: ObjectID = undefined;

  // The LLM triage analysis posted back onto the insight when it completes.
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    title: "Triage Summary (in Markdown)",
    description:
      "The AI triage analysis for this insight: probable root cause, blast radius and suggested action, with citations.",
  })
  public triageSummaryMarkdown?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Triage Completed At",
    description: "When the AI triage analysis completed.",
  })
  public triageCompletedAt?: Date = undefined;

  /*
   * The one-click human verdict on this insight (Confirmed or Dismissed).
   * This IS the G11 precision measurement: confirm/dismiss rates per
   * insight type. Written only by the server via the verdict endpoint
   * (empty create/update ACL, like every other column on this table).
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(AIInsightHumanVerdict),
    title: "Human Verdict",
    description:
      "The one-click human verdict on this insight (Confirmed or Dismissed). Null until a user weighs in.",
    canReadOnRelationQuery: true,
  })
  public humanVerdict?: AIInsightHumanVerdict = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Human Verdict At",
    description:
      "When the human verdict was recorded or last changed, or when a person reopened the insight.",
  })
  public humanVerdictAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Human Verdict By User ID",
    description: "The user who recorded (or last changed) the human verdict.",
  })
  public humanVerdictByUserId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    modelType: User,
  })
  public createdByUser?: User = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created by User ID",
    description:
      "User ID who created this object (if this object was created by a User)",
  })
  public createdByUserId?: ObjectID = undefined;
}
