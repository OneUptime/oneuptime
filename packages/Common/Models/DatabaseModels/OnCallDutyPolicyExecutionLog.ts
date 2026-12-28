import Incident from "./Incident";
import Monitor from "./Monitor";
import OnCallDutyPolicy from "./OnCallDutyPolicy";
import OnCallDutyPolicyEscalationRule from "./OnCallDutyPolicyEscalationRule";
import Project from "./Project";
import Team from "./Team";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import OwnedThrough from "../../Types/Database/AccessControl/OwnedThrough";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import CanAccessIfCanReadOn from "../../Types/Database/CanAccessIfCanReadOn";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import ServerOwned from "../../Types/Database/ServerOwned";
import TableMetadata from "../../Types/Database/TableMetadata";
import TimeOrderedIds from "../../Types/Database/TimeOrderedIds";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import OnCallDutyPolicyStatus from "../../Types/OnCallDutyPolicy/OnCallDutyPolicyStatus";
import { OnCallFireDrillFailureRecord } from "../../Types/OnCallDutyPolicy/OnCallFireDrill";
import { OnCallPolicyAiHoldOutcome } from "../../Types/OnCallDutyPolicy/OnCallPolicyAiHold";
import { OnCallTestPageRecordKind } from "../../Types/OnCallDutyPolicy/OnCallTestPage";
import Permission from "../../Types/Permission";
import UserNotificationEventType from "../../Types/UserNotification/UserNotificationEventType";
import Alert from "./Alert";
import AlertEpisode from "./AlertEpisode";
import IncidentEpisode from "./IncidentEpisode";
import EnableWorkflow from "../../Types/Database/EnableWorkflow";

/*
 * ONE PAGE: PEOPLE PAGED ABOUT AN INCIDENT, AN ALERT OR AN EPISODE, AND WHAT
 * CAME OF IT.
 *
 * Most pages are an on-call policy's run: the policy's escalation rules page
 * people in turn until somebody acknowledges. A page can also be direct -
 * people named one by one, a team's members, whoever is on call in a
 * schedule - with no policy behind it: a workflow's Page Users, Page a Team
 * and Page Whoever Is On Call steps start those (OnCallPageService). A
 * direct page has no onCallDutyPolicyId, and pages everybody it names once,
 * straight away; each person is reached through their own On-Call Rules
 * either way, and acknowledging the page acknowledges the record
 * (Types/OnCallDutyPolicy/OnCallDirectPage).
 */
@TableBillingAccessControl({
  create: PlanType.Growth,
  read: PlanType.Growth,
  update: PlanType.Growth,
  delete: PlanType.Growth,
})
@EnableWorkflow({
  create: true,
  delete: true,
  update: true,
  read: true,
})
@EnableDocumentation()
@CanAccessIfCanReadOn("onCallDutyPolicy")
@TenantColumn("projectId")
@TableAccessControl({
  create: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.OnCallAdmin,
    Permission.OnCallMember,
    Permission.CreateProjectOnCallDutyPolicyExecutionLog,
  ],
  read: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.Viewer,
    Permission.OnCallAdmin,
    Permission.OnCallMember,
    Permission.OnCallViewer,
    Permission.ReadProjectOnCallDutyPolicyExecutionLog,
  ],
  delete: [],
  update: [],
})
@CrudApiEndpoint(new Route("/on-call-duty-policy-execution-log"))
@OwnedThrough("onCallDutyPolicyId", OnCallDutyPolicy)
@TimeOrderedIds()
/*
 * The runs whose acknowledgement timeout's clock is running
 * (acknowledgementTimeoutStartedAt): at most one for each record and policy
 * that pages again, so the index holds a handful, and the worker that pages
 * again reads them every minute (OnCallAcknowledgementTimeout).
 */
/*
 * The On-Call Policy Logs list (ExecutionLogsTable): a project's runs, or a
 * policy's, newest first. Without these the list read every run of the
 * project or policy and sorted them for each page. Each also serves every
 * read by its leading column alone - a project's or a policy's runs, and
 * the ON DELETE CASCADE of either - which bare indexes on projectId and
 * onCallDutyPolicyId used to. A policy's list filters on its project too;
 * statistics that say a policy's runs are all in its project let the
 * planner read it in order (AddOnCallExecutionLogListIndexes1809165100000).
 */
/*
 * A monitor's fire drills (#9386), newest first: its When this goes down
 * card reads the last one. Only a fire drill's tests name a monitor, so the
 * index holds a handful of rows, and serves the ON DELETE SET NULL of a
 * monitor that is deleted as well.
 */
/*
 * ("createdAt") for the daily purge by age (OlderRowsPurge), which reads
 * every project's rows written before its cutoff. A B-tree, not BRIN: once
 * purged pages are written again, a BRIN range keeps its oldest minimum and
 * the read visits it anyway (#12736).
 */
@TableMetadata({
  tableName: "OnCallDutyPolicyExecutionLog",
  singularName: "On-Call Policy Execution Log",
  pluralName: "On-Call Policy Execution Logs",
  // Its names before #6817, which the API, the CLI and MCP keep.
  apiSingularName: "On-Call Duty Execution Log",
  apiPluralName: "On-Call Duty Execution Log",
  icon: IconProp.Call,
  tableDescription:
    "Each time an on-call policy runs: what started it, how far it got, and who it paged.",
})
/*
 * Deleting a team clears it from the runs it acknowledged (ON DELETE SET
 * NULL). Without an index the database reads the whole table to find them,
 * inside the delete (#12206). Partial, so a row that names none costs no
 * entry.
 */
/*
 * A row names the record that paged, and holds NULL in each other key.
 * Every read by one of these keys asks for a value - the database's own
 * when the record a key names is deleted, the logs of one record - never
 * NULL. So each index holds only the rows that set its key (WHERE ... IS
 * NOT NULL), and a row costs an entry in the indexes of the keys it sets
 * alone, where it cost one in each (#12207).
 */
export default class OnCallDutyPolicyExecutionLog extends BaseModel {
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to Project Resource in which this object belongs",
    example: "5f8b9c0d-e1a2-4b3c-8d5e-6f7a8b9c0d1e",
  })
  public project?: Project = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  // Indexed with createdAt (see the class): the list's order.
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of your OneUptime Project in which this object belongs",
    example: "5f8b9c0d-e1a2-4b3c-8d5e-6f7a8b9c0d1e",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "onCallDutyPolicyId",
    type: TableColumnType.Entity,
    modelType: OnCallDutyPolicy,
    title: "On-Call Policy",
    description:
      "Relation to On-Call Policy which belongs to this execution log event.",
    example: "e5f6a7b8-c9d0-1234-ef01-345678901234",
  })
  public onCallDutyPolicy?: OnCallDutyPolicy = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  /*
   * Empty for a direct page, which no on-call policy is behind. Not
   * `required`, so OneUptime's own create of one passes DatabaseService
   * .checkRequiredFields; every other create still has to name the policy
   * it runs (OnCallDutyPolicyExecutionLogService.onBeforeCreate). Indexed
   * with createdAt (see the class): the policy's list of runs.
   */
  @TableColumn({
    type: TableColumnType.ObjectID,
    canReadOnRelationQuery: true,
    title: "On-Call Policy ID",
    description:
      "ID of the On-Call Policy this execution log is a run of. Required when you create one. Empty for a direct page: people, a team or an on-call schedule paged without an on-call policy.",
    example: "e5f6a7b8-c9d0-1234-ef01-345678901234",
  })
  public onCallDutyPolicyId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "triggeredByIncidentId",
    type: TableColumnType.Entity,
    modelType: Incident,
    title: "Triggered By Incident",
    description: "Relation to Incident which triggered this on-call policy.",
    example: "f6a7b8c9-d0e1-2345-f012-456789012345",
  })
  public triggeredByIncident?: Incident = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  /*
   * Indexed where set (see the class): deleting the record it points at
   * finds these rows by it (the foreign key's ON DELETE), as the purge of
   * resolved incidents and alerts does in batches (#6903), without reading
   * the whole table.
   */
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Triggered By Incident ID",
    required: false,
    description:
      "ID of the incident which triggered this on-call escalation policy.",
    example: "f6a7b8c9-d0e1-2345-f012-456789012345",
  })
  public triggeredByIncidentId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "triggeredByAlertId",
    type: TableColumnType.Entity,
    modelType: Alert,
    title: "Triggered By Alert",
    description: "Relation to Alert which triggered this on-call policy.",
    example: "a7b8c9d0-e1f2-3456-0123-567890123456",
  })
  public triggeredByAlert?: Alert = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  /*
   * Indexed where set (see the class): deleting the record it points at
   * finds these rows by it (the foreign key's ON DELETE), as the purge of
   * resolved incidents and alerts does in batches (#6903), without reading
   * the whole table.
   */
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Triggered By Alert ID",
    required: false,
    description:
      "ID of the incident which triggered this on-call escalation policy.",
    example: "a7b8c9d0-e1f2-3456-0123-567890123456",
  })
  public triggeredByAlertId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "triggeredByAlertEpisodeId",
    type: TableColumnType.Entity,
    modelType: AlertEpisode,
    title: "Triggered By Alert Episode",
    description:
      "Relation to the alert episode which triggered this on-call escalation policy.",
  })
  public triggeredByAlertEpisode?: AlertEpisode = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Triggered By Alert Episode ID",
    description:
      "ID of the alert episode which triggered this on-call escalation policy.",
    example: "a7b8c9d0-e1f2-3456-0123-567890123456",
  })
  public triggeredByAlertEpisodeId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "triggeredByIncidentEpisodeId",
    type: TableColumnType.Entity,
    modelType: IncidentEpisode,
    title: "Triggered By Incident Episode",
    description:
      "Relation to the incident episode which triggered this on-call escalation policy.",
  })
  public triggeredByIncidentEpisode?: IncidentEpisode = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Triggered By Incident Episode ID",
    description:
      "ID of the incident episode which triggered this on-call escalation policy.",
    example: "a7b8c9d0-e1f2-3456-0123-567890123456",
  })
  public triggeredByIncidentEpisodeId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(OnCallDutyPolicyStatus),
    title: "Status",
    description: "Status of this execution",
    canReadOnRelationQuery: false,
    example: "Executing",
    serverOwned: ServerOwned.Always,
  })
  public status?: OnCallDutyPolicyStatus = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.LongText,
    title: "Status Message",
    description: "Status message of this execution",
    canReadOnRelationQuery: false,
    example:
      "On-call policy execution started. Notifying primary on-call team members.",
    serverOwned: ServerOwned.Always,
  })
  public statusMessage?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(UserNotificationEventType),
    title: "Notification Event Type",
    description: "Type of event that triggered this on-call policy.",
    canReadOnRelationQuery: false,
    example: "Incident Created",
  })
  public userNotificationEventType?: UserNotificationEventType = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Created by User",
    description:
      "Relation to User who created this object (if this object was created by a User)",
    example: "a1b2c3d4-e5f6-7890-abcd-ef1234567890",
  })
  public createdByUser?: User = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created by User ID",
    description:
      "User ID who created this object (if this object was created by a User)",
    example: "a1b2c3d4-e5f6-7890-abcd-ef1234567890",
  })
  public createdByUserId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "acknowledgedByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Acknowledged by User",
    description:
      "Relation to User who acknowledged this policy execution (if this policy was acknowledged by a User)",
    example: "c3d4e5f6-a7b8-9012-cdef-123456789012",
  })
  public acknowledgedByUser?: User = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Acknowledged by User ID",
    description:
      "User ID who acknowledged this object (if this object was acknowledged by a User)",
    example: "c3d4e5f6-a7b8-9012-cdef-123456789012",
  })
  public acknowledgedByUserId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],

    update: [],
  })
  @TableColumn({
    type: TableColumnType.Date,
    title: "Acknowledged At",
    description: "When was this policy execution acknowledged?",
    example: "2024-01-15T10:45:00.000Z",
    serverOwned: ServerOwned.Always,
  })
  public acknowledgedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "acknowledgedByTeamId",
    type: TableColumnType.Entity,
    modelType: Team,
    title: "Acknowledged by Team",
    description:
      "Relation to Team who acknowledged this policy execution (if this policy was acknowledged by a Team)",
    example: "d4e5f6a7-b8c9-0123-def0-234567890123",
  })
  public acknowledgedByTeam?: Team = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Acknowledged by Team ID",
    description:
      "Team ID who acknowledged this object (if this object was acknowledged by a Team)",
    example: "d4e5f6a7-b8c9-0123-def0-234567890123",
  })
  public acknowledgedByTeamId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  /*
   * In no index, as the other columns a step writes alone
   * (lastEscalationRuleExecutedAt, executeNextEscalationRuleInMinutes,
   * onCallPolicyExecutionRepeatCount): every read of them reads the run by
   * its _id, so an index by one was written on every step and read by
   * nothing. A step's claim and a new pass's count change none of the
   * table's indexed columns, so their updates can be HOT (#8104).
   */
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Executed Escalation Rule Order",
    description: "Which escalation rule was executed?",
    canReadOnRelationQuery: true,
    example: 2,
    serverOwned: ServerOwned.Always,
  })
  public lastExecutedEscalationRuleOrder?: number = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [],
    update: [],
  })
  // In no index: see lastExecutedEscalationRuleOrder.
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Last Escalation Rule Executed At",
    description: "When was the escalation rule executed?",
    canReadOnRelationQuery: true,
    example: "2024-01-15T10:30:00.000Z",
    serverOwned: ServerOwned.Always,
  })
  public lastEscalationRuleExecutedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "lastExecutedEscalationRuleId",
    type: TableColumnType.Entity,
    modelType: OnCallDutyPolicyEscalationRule,
    title: "Last Executed Escalation Rule",
    description: "Relation to On-Call Policy Last Executed Escalation Rule.",
    example: "e5f6a7b8-c9d0-1234-ef01-345678901234",
  })
  public lastExecutedEscalationRule?: OnCallDutyPolicyEscalationRule =
    undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  /*
   * Indexed: deleting an escalation rule finds the runs that last executed
   * it by this column (the foreign key's ON DELETE SET NULL, issue #9036) -
   * for every rule of a policy deleted with it, too - without reading the
   * whole table. Empty while the run has started no level, and once the
   * level it is on was deleted: lastExecutedEscalationRuleOrder tells the
   * two apart (OnCallRunLevel).
   */
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Last Executed Escalation Rule ID",
    description: "ID of your On-Call Policy Last Executed Escalation Rule.",
    example: "e5f6a7b8-c9d0-1234-ef01-345678901234",
    serverOwned: ServerOwned.Always,
  })
  public lastExecutedEscalationRuleId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [],
    update: [],
  })
  // In no index: see lastExecutedEscalationRuleOrder.
  @TableColumn({
    type: TableColumnType.Number,
    required: false,
    canReadOnRelationQuery: true,
    title: "Execute next escalation rule in minutes",
    description:
      "How many minutes should we wait before executing the next escalation rule?",
    example: 15,
    serverOwned: ServerOwned.Always,
  })
  public executeNextEscalationRuleInMinutes?: number = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  // In no index: see lastExecutedEscalationRuleOrder.
  @TableColumn({
    type: TableColumnType.Number,
    required: true,
    isDefaultValueColumn: true,
    canReadOnRelationQuery: true,
    title: "On-Call Policy Execution Repeat Count",
    description: "How many times did we execute this on-call policy?",
    defaultValue: 1,
    example: 3,
    serverOwned: ServerOwned.Always,
  })
  public onCallPolicyExecutionRepeatCount?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    required: true,
    isDefaultValueColumn: true,
    title: "Schedule Gap Retry Count",
    description:
      "How many times the current escalation rule has been re-sampled because its target schedule(s) momentarily had no on-call user.",
    defaultValue: 0,
    example: 0,
  })
  public scheduleGapRetryCount?: number = undefined;

  /*
   * When the run starts paging, for a run that waits to: one an on-call rule
   * held until its working hours (OnCallDutyPolicyRunWait). It is created
   * Waiting with the moment it is to start, and once the worker starts it,
   * this is the moment it did - so how long it has been starting is measured
   * from then (TimeoutStuckExecutions). Empty for a run that paged straight
   * away.
   *
   * No caller may write it: OneUptime holds a run (executePolicy) and starts
   * it (startWaitingRun).
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    title: "Paging Starts At",
    description:
      "When this run starts paging, when it waited to: an on-call rule that pages only during working hours held it until they began. Empty when it paged straight away.",
    canReadOnRelationQuery: false,
    example: "2024-01-15T09:00:00.000Z",
  })
  public pagingStartsAt?: Date = undefined;

  /*
   * Why a run that waited for working hours started paging before they
   * began: its record changed - raised to a higher severity, say - and now
   * matches an on-call rule that pages right away (WaitingRunsOnRecordChange).
   * "The alert now matches on-call rule "P1 alerts", which pages right
   * away." Its record's feed and its Slack and Microsoft Teams message say
   * so. Empty for every other run.
   *
   * No caller may write it: OneUptime starts the run (startWaitingRun).
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.LongText,
    required: false,
    title: "Paging Started Early Reason",
    description:
      "Why this run started paging before the working hours it waited for began: its record came to match an on-call rule that pages right away. Empty for every other run.",
    canReadOnRelationQuery: false,
    example:
      'The alert now matches on-call rule "P1 alerts", which pages right away.',
  })
  public pagingStartedEarlyReason?: string = undefined;

  /*
   * For a run OneUptime AI held while it worked (OnCallPolicyAiHold): Holding
   * while it waits, then how the hold ended - Resolved by AI, Recovered on its
   * own, Handled by a person, Handed off, Hold time ran out or Page now
   * pressed. Empty for every other run.
   *
   * No caller may write it: OneUptime holds the run and ends the hold.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(OnCallPolicyAiHoldOutcome),
    required: false,
    title: "OneUptime AI Hold",
    description:
      "For a run OneUptime AI held while it investigated and fixed: Holding while it waits, then how the hold ended - Resolved by AI, Recovered on its own, Handled by a person, Handed off, Hold time ran out or Page now pressed. Empty for every other run.",
    canReadOnRelationQuery: false,
    example: OnCallPolicyAiHoldOutcome.ResolvedByAI,
  })
  public aiHoldOutcome?: OnCallPolicyAiHoldOutcome = undefined;

  /*
   * The acknowledgement timeout's clock (OnCallAcknowledgementTimeout): set
   * on a policy's latest run for a record while the record is acknowledged
   * and the policy pages again after an acknowledgement - the moment the
   * record (or a page of this run) was last acknowledged. The worker that
   * pages again reads every run that has one, through the partial index
   * above, and clears it when it pages again or the clock stops. Empty for
   * every other run.
   *
   * No caller may write it: OneUptime starts and stops the clock.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    title: "Acknowledgement Timeout Started At",
    description:
      "When the acknowledgement timeout started counting for this run's record: its last acknowledgement. Empty when it is not counting.",
    canReadOnRelationQuery: false,
    example: "2024-01-15T09:00:00.000Z",
  })
  public acknowledgementTimeoutStartedAt?: Date = undefined;

  /*
   * A page again: this run pages again because its record stayed
   * acknowledged without being resolved (OnCallAcknowledgementTimeout).
   * Which time, from 1 - at most a few times for one record and policy.
   * Empty for every other run.
   *
   * No caller may write it: OneUptime starts a page again.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    required: false,
    title: "Page Again Number",
    description:
      "For a run that pages again because its record stayed acknowledged without being resolved: which time, from 1. Empty for every other run.",
    canReadOnRelationQuery: false,
    example: 1,
  })
  public pageAgainNumber?: number = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "triggeredByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Triggered by User",
    description: "Relation to User who triggered on-clal policy",
    example: "f6a7b8c9-d0e1-2345-f012-456789012345",
  })
  public triggeredByUser?: User = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Triggered by User ID",
    description: "User ID who triggered this on-call policy",
    example: "f6a7b8c9-d0e1-2345-f012-456789012345",
  })
  public triggeredByUserId?: ObjectID = undefined;

  /*
   * The workflow whose step started this page, and the name it had then:
   * a Page step, or a step that creates an execution log. Kept as the id
   * and the name rather than as a relation, as the audit log keeps them: the
   * page's feed, its Slack and Microsoft Teams message and the Dashboard say
   * "Workflow <name>" to people who may not read workflows, and long after
   * the workflow is renamed or deleted.
   *
   * No caller may write either: OneUptime stamps them once a create has
   * passed every check (OnCallDutyPolicyExecutionLogService
   * .onCreatePermitted).
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    title: "Triggered by Workflow ID",
    description:
      "ID of the workflow whose step started this page, when a workflow did.",
    example: "0a1b2c3d-4e5f-6789-abcd-ef0123456789",
  })
  public triggeredByWorkflowId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    title: "Triggered by Workflow Name",
    description:
      "Name of the workflow whose step started this page, as it was then.",
    example: "Page the on-call engineer for critical incidents",
  })
  public triggeredByWorkflowName?: string = undefined;

  /*
   * What the person who paged wrote to the people the page reaches: the
   * message typed with `/oneuptime page` in Slack or "page" in Microsoft
   * Teams, in an incident's or an alert's own channel, where the page is
   * about that incident or alert (WorkspacePage). The run's Slack and
   * Microsoft Teams message quotes it under its first line, and the people
   * paged read it in their notifications (OnCallPersonPage). Empty for a
   * page with no message, and for every run OneUptime starts on its own.
   *
   * No caller may write it: OneUptime writes it as it starts the page
   * (OnCallPageService).
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.LongText,
    required: false,
    title: "Page Message",
    description:
      "What the person who paged from Slack or Microsoft Teams wrote to the people this page reaches.",
    canReadOnRelationQuery: false,
    example: "Can you check the database connection pool?",
  })
  public pageMessage?: string = undefined;

  /*
   * Whether this run pages its people as observers (OnCallObserverPage):
   * they are kept informed, and answering their page only says they have
   * seen it - the record is not acknowledged, nobody else's page stops, and
   * nobody becomes its Incident Commander. Set as the run is created - by an
   * on-call rule that pages as observers, a workflow's page step, a page
   * from Slack or Microsoft Teams, or whoever executes a policy on a record
   * from the Dashboard or the API - and never changed after. False for every
   * run that existed before, which all paged responders.
   *
   * Read on a relation too: it is what a page is, for the people it paged,
   * and the mobile app's My Pages reads it through each person's own page
   * (UserOnCallLog.onCallDutyPolicyExecutionLog) to say "FYI (observer)".
   */
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    required: false,
    isDefaultValueColumn: true,
    defaultValue: false,
    canReadOnRelationQuery: true,
    title: "Paged as Observers",
    description:
      "Whether this run pages its people as observers: they are kept informed, and acknowledging their page only says they have seen it - the incident or alert is not acknowledged, and nobody else's page stops.",
    example: false,
  })
  public isObserverPage?: boolean = undefined;

  /*
   * A TEST PAGE (Types/OnCallDutyPolicy/OnCallTestPage): a run whose event
   * type is Test Page has no incident or alert behind it, and stands in for
   * one, or for an episode of either - these say which. The kind of record
   * (OnCallTestPageRecordKind) and one of its severities choose each person's
   * On-Call Rules, as a real page of that kind and severity chooses them.
   * Empty for every other run.
   *
   * The severity is kept by its id alone, as the test pages it: a severity
   * deleted afterwards leaves the run's history as it was.
   *
   * No caller may write them: OneUptime starts a test page
   * (OnCallTestPageService), once it has checked who may send it and how
   * often.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(OnCallTestPageRecordKind),
    required: false,
    title: "Test Page Record Kind",
    description:
      "For a test page: the kind of record it stands in for - Incident, IncidentEpisode, Alert or AlertEpisode - whose On-Call Rules it runs. Empty for every other run.",
    canReadOnRelationQuery: true,
    example: OnCallTestPageRecordKind.Incident,
  })
  public testPageRecordKind?: OnCallTestPageRecordKind = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    title: "Test Page Severity ID",
    description:
      "For a test page: the incident or alert severity whose On-Call Rules it runs. Empty for every other run.",
    canReadOnRelationQuery: true,
    example: "1a2b3c4d-5e6f-7a8b-9c0d-1e2f3a4b5c6d",
  })
  public testPageSeverityId?: ObjectID = undefined;

  /*
   * A policy's test that walks every escalation level, each after a short
   * wait (ON_CALL_TEST_PAGE_ESCALATION_WAIT_IN_MINUTES), rather than paging
   * its first level only. False for every other run.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    required: false,
    isDefaultValueColumn: true,
    defaultValue: false,
    canReadOnRelationQuery: true,
    title: "Test Page Walks Escalation",
    description:
      "For a test of an on-call policy: whether it walks every escalation level, each after a short wait, rather than paging the first level only.",
    example: false,
  })
  public testPageWalksEscalation?: boolean = undefined;

  /*
   * A FIRE DRILL'S TEST (#9386, Types/OnCallDutyPolicy/OnCallFireDrill): a
   * test of an on-call policy that a monitor's fire drill started, beside
   * the tests of the other policies the same failure pages. They say which
   * drill (testPageFireDrillId, the same on every test it started), the
   * monitor whose failure it rehearsed (testPageFireDrillMonitorId), and
   * that failure as the drill's dialog named it (testPageFireDrillFailure):
   * so the monitor's When this goes down card says how its last drill
   * went, and the run's row in the policy's execution logs says it was part
   * of one. Empty for every other run.
   *
   * The monitor's reference clears itself when the monitor is deleted (ON
   * DELETE SET NULL): the policy's tests stay in its history.
   *
   * No caller may write them: OneUptime starts a fire drill
   * (OnCallFireDrillService), once it has checked who may run it and how
   * often.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    title: "Test Page Fire Drill ID",
    description:
      "For a test started by a monitor's fire drill: the drill, the same on the test of every on-call policy it started. Empty for every other run.",
    canReadOnRelationQuery: true,
    example: "2b3c4d5e-6f7a-4b8c-9d0e-1f2a3b4c5d6e",
  })
  public testPageFireDrillId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "testPageFireDrillMonitorId",
    type: TableColumnType.Entity,
    modelType: Monitor,
    title: "Test Page Fire Drill Monitor",
    description:
      "For a test started by a monitor's fire drill: the monitor whose failure the drill rehearsed.",
    example: "3c4d5e6f-7a8b-4c9d-8e0f-2a3b4c5d6e7f",
  })
  public testPageFireDrillMonitor?: Monitor = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    title: "Test Page Fire Drill Monitor ID",
    description:
      "For a test started by a monitor's fire drill: ID of the monitor whose failure the drill rehearsed. Empty for every other run, and once the monitor is deleted.",
    canReadOnRelationQuery: true,
    example: "3c4d5e6f-7a8b-4c9d-8e0f-2a3b4c5d6e7f",
  })
  public testPageFireDrillMonitorId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicyExecutionLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    title: "Test Page Fire Drill Failure",
    description:
      "For a test started by a monitor's fire drill: the failure the drill rehearsed, as its dialog named it - the criteria's name, and how long an alert stays open before an alert incident rule declares the incident tested. Empty for every other run.",
    example: { criteriaName: "Offline" },
  })
  public testPageFireDrillFailure?: OnCallFireDrillFailureRecord = undefined;
}
