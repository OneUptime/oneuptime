import Incident from "./Incident";
import Label from "./Label";
import Project from "./Project";
import SecurityCasePriority from "./SecurityCasePriority";
import SecurityCaseStatus from "./SecurityCaseStatus";
import Team from "./Team";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import ColumnLength from "../../Types/Database/ColumnLength";
import ColumnType from "../../Types/Database/ColumnType";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableAuditLog from "../../Types/Database/EnableAuditLog";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import EnableMCP from "../../Types/Database/EnableMCP";
import EnableWorkflow from "../../Types/Database/EnableWorkflow";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import RelationReaders from "../../Types/Database/RelationReaders";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import { JSONArray, JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import SecurityCaseAiVerdict from "../../Types/SecurityCase/SecurityCaseAiVerdict";
import {
  SecurityCaseAiResponseState,
  SecurityCaseHandOffReason,
} from "../../Types/SecurityCase/SecurityCaseAi";
import { SecurityCaseAiHoldOutcome } from "../../Types/SecurityCase/SecurityCaseAiHold";
import SecurityCaseVerdict from "../../Types/SecurityCase/SecurityCaseVerdict";
import SecurityDetectionSource from "../../Types/SecurityCase/SecurityDetectionSource";
import {
  Column,
  Entity,
  Index,
  JoinColumn,
  JoinTable,
  ManyToMany,
  ManyToOne,
} from "typeorm";

/*
 * A security case is the unit of work of a security team: one threat, made
 * of the detections that point at it, with somebody on it, a status, and in
 * the end a verdict. Its status and its priority are among its project's own
 * (SecurityCaseStatus, SecurityCasePriority), read by what they mean - which
 * status is the new, the contained, the closed one; which priority each
 * detection severity opens a case at - never by their names. Detection
 * rules, threat-intel matches and the products
 * a project connects all raise detections; detections about the same thing
 * (the same user, host or address) gather in one open case instead of
 * paging an analyst once per rule per minute.
 *
 * It reads through the Security tiers like the rest of the SIEM: a case is
 * the investigation trail of a possible breach, which is exactly what a
 * project-wide Viewer must not be handed by default. Working a case
 * (assigning, changing status and priority, closing) is the Member tier's
 * job; deleting one destroys that trail, so it is the Admin tier's.
 */
/*
 * Through a relation too (#10310). A data security issue names the case it
 * is worked in, and a custom role that reads issues reads the issue: of the
 * case, which one it is, by its number, and nothing of the investigation.
 * Its title, verdict, status and priority, who it is assigned to, where it
 * came from, its detections, its incident and its due and missed dates are
 * held to the case's own read (RelationReaders.ColumnReaders), as the rest
 * of a case is.
 */
const readPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.SecurityMember,
  Permission.SecurityViewer,
  Permission.ReadSecurityCase,
];

const createPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.SecurityMember,
  Permission.CreateSecurityCase,
];

const updatePermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.SecurityMember,
  Permission.EditSecurityCase,
];

const deletePermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.DeleteSecurityCase,
];

// Columns only OneUptime writes: numbers, counts and timestamps.
const serverWrittenColumnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: [],
  read: readPermissions,
  update: [],
};

@EnableDocumentation()
@EnableMCP()
@EnableAuditLog()
@TableBillingAccessControl({
  create: PlanType.Free,
  read: PlanType.Free,
  update: PlanType.Free,
  delete: PlanType.Free,
})
@TenantColumn("projectId")
@TableAccessControl({
  create: createPermissions,
  read: readPermissions,
  delete: deletePermissions,
  update: updatePermissions,
})
@CrudApiEndpoint(new Route("/security-case"))
@EnableWorkflow({
  create: true,
  delete: true,
  update: true,
  read: true,
})
@Entity({
  name: "SecurityCase",
})
@TableMetadata({
  tableName: "SecurityCase",
  singularName: "Security Case",
  pluralName: "Security Cases",
  icon: IconProp.ShieldExclamation,
  tableDescription:
    "A possible threat to investigate: the detections that point at it, who is on it, its priority and status, and the verdict it closed with.",
  enableRealtimeEventsOn: {
    create: true,
    update: true,
    delete: true,
  },
})
@Index(["projectId", "securityCaseStatusId"])
@Index(["projectId", "groupingKey"])
export default class SecurityCase extends BaseModel {
  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to the project this case belongs to.",
  })
  @ManyToOne(
    () => {
      return Project;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "projectId" })
  public project?: Project = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: [],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of the project this case belongs to.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @Index()
  @TableColumn({
    type: TableColumnType.Number,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Case Number",
    description:
      "The case's number in this project, counting up from 1 as cases are opened.",
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public caseNumber?: number = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Case Number With Prefix",
    description:
      "The case number with the project's case number prefix in front of it, like CASE-42.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public caseNumberWithPrefix?: string = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: true,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Title",
    description: "What the case is about, in a line.",
  })
  @Column({
    nullable: false,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public title?: string = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Markdown,
    title: "Description",
    description:
      "What is known about the threat, in Markdown. A case opened by a detection starts with the detection's description.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Markdown,
  })
  public description?: string = undefined;

  /*
   * Where the case stands: one of the project's case statuses. A case
   * created without one starts in the project's new status; one in a
   * status that counts as closed carries a verdict
   * (Common/Utils/SecurityCase/SecurityCaseStatuses). A status cases are in
   * cannot be deleted (the key refuses it, NO ACTION).
   */
  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    manyToOneRelationColumn: "securityCaseStatusId",
    type: TableColumnType.Entity,
    modelType: SecurityCaseStatus,
    title: "Status",
    description:
      "Where the case stands: one of the project's case statuses. Every case starts in the new status; closing it records a verdict.",
  })
  @ManyToOne(
    () => {
      return SecurityCaseStatus;
    },
    {
      eager: false,
      nullable: true,
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "securityCaseStatusId" })
  public securityCaseStatus?: SecurityCaseStatus = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Status ID",
    description:
      "ID of the case's status. Optional on create: a new case starts in the project's new status.",
    example: "d4e5f6a7-b8c9-4123-8def-456789012345",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public securityCaseStatusId?: ObjectID = undefined;

  /*
   * How urgent the case is: one of the project's case priorities, ranked by
   * their order. A case opened by a detection starts at the priority of the
   * detection's severity and rises when a more severe one joins it; one a
   * person opens starts at the medium priority
   * (Common/Utils/SecurityCase/SecurityCasePriorities).
   */
  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    manyToOneRelationColumn: "securityCasePriorityId",
    type: TableColumnType.Entity,
    modelType: SecurityCasePriority,
    title: "Priority",
    description:
      "How urgent the case is: one of the project's case priorities. A detection's case starts at its severity's priority and rises with worse ones.",
  })
  @ManyToOne(
    () => {
      return SecurityCasePriority;
    },
    {
      eager: false,
      nullable: true,
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "securityCasePriorityId" })
  public securityCasePriority?: SecurityCasePriority = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Priority ID",
    description:
      "ID of the case's priority. Optional on create: a case opened by hand starts at the project's medium priority.",
    example: "e5f6a7b8-c9d0-4234-9efa-567890123456",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public securityCasePriorityId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SecurityCaseVerdict),
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Verdict",
    description:
      "What the case turned out to be, set when it is closed: True Positive, Benign Positive, False Positive or Undetermined.",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public verdict?: SecurityCaseVerdict = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Markdown,
    title: "Closing Note",
    description:
      "Why the case was closed the way it was, in Markdown: what was found and what was done.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Markdown,
  })
  public closingNote?: string = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    manyToOneRelationColumn: "assignedToUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Assigned To User",
    description: "The person working the case.",
  })
  @ManyToOne(
    () => {
      return User;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "assignedToUserId" })
  public assignedToUser?: User = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Assigned To User ID",
    description: "ID of the person working the case.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public assignedToUserId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    manyToOneRelationColumn: "assignedToTeamId",
    type: TableColumnType.Entity,
    modelType: Team,
    title: "Assigned To Team",
    description:
      "The team whose queue the case is in, whether or not one person has picked it up.",
  })
  @ManyToOne(
    () => {
      return Team;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "assignedToTeamId" })
  public assignedToTeam?: Team = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Assigned To Team ID",
    description: "ID of the team whose queue the case is in.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public assignedToTeamId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SecurityDetectionSource),
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Source",
    description:
      "What opened the case: a Detection Rule, Threat Intel, a Connected Product, Entity Risk, or a person (Manual).",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public source?: SecurityDetectionSource = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Entities",
    description:
      "The users, hosts, IP addresses, domains and files the case is about, each as { type, value }. Detections add theirs as they join the case.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public entities?: JSONArray = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "MITRE ATT&CK Tactics",
    description:
      "ATT&CK tactic ids (TA0006) the case's detections are tagged with.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public mitreTactics?: Array<string> = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "MITRE ATT&CK Techniques",
    description:
      "ATT&CK technique ids (T1110) the case's detections are tagged with.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public mitreTechniques?: Array<string> = undefined;

  /*
   * The values of the project's own case fields (SecurityCaseCustomField),
   * keyed by each field's name, as every record with custom fields keeps
   * them: filled in on the case's Custom Fields page, by the API, Terraform
   * or MCP, and listed as columns of the case queue.
   */
  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    isDefaultValueColumn: false,
    required: false,
    type: TableColumnType.JSON,
    title: "Custom Fields",
    description:
      "The values of the project's own security case fields (Security Events > Settings > Custom Fields), by each field's name.",
    example: { "Business Unit": "Finance" },
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public customFields?: JSONObject = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    volatile: true,
    type: TableColumnType.Number,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Detection Count",
    description: "How many distinct detections the case holds.",
    defaultValue: 0,
    isDefaultValueColumn: true,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    default: 0,
  })
  public detectionCount?: number = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "First Detected At",
    description: "When the case's earliest detection fired.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public firstDetectedAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @Index()
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Last Detected At",
    description: "When a detection of the case last fired.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public lastDetectedAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Acknowledged At",
    description:
      "When somebody first took the case on: assigned it to a person, or moved it out of New. The time to acknowledge is measured to here.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public acknowledgedAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Contained At",
    description:
      "When the case first reached Contained. The time to contain is measured to here.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public containedAt?: Date = undefined;

  /*
   * TIME TO BLOCK (#10350): when an automatic response policy's block of
   * one of the case's addresses first took hold at an edge, and how long
   * that was after the address's first malicious request. Written once, by
   * OneUptime, as the block takes hold.
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Blocked At",
    description:
      "When an automatic response policy's block of one of the case's addresses first took hold at an edge.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public blockedAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Number,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Time to Block (Seconds)",
    description:
      "Seconds from the address's first malicious request to an automatic response policy's block of it taking hold.",
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public timeToBlockInSeconds?: number = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @Index()
  @TableColumn({
    type: TableColumnType.Date,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Closed At",
    description:
      "When the case was closed. Cleared if it is reopened. The time to close is measured to here.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public closedAt?: Date = undefined;

  /*
   * RESPONSE TARGETS (Common/Utils/SecurityCase/SecurityCaseTargets): when
   * the case must be acknowledged and contained by, from its priority's
   * targets - set as it opens, moved as its priority changes, the contain
   * one started again when it is reopened. Each is met by the milestone
   * above (acknowledgedAt; containedAt, or closedAt for a case closed
   * without being contained). OneUptime stamps when it warned the people on
   * the case that a target was about to be missed, and when one was missed:
   * each is said once. Written only by OneUptime.
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Acknowledge By",
    description:
      "When the case must be acknowledged by, from its priority's Acknowledge Within target. Empty when its priority has no target, or when it was acknowledged as it opened.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public acknowledgeDueAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Contain By",
    description:
      "When the case must be contained or closed by, from its priority's Contain Within target. Empty when its priority has no target.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public containDueAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    computed: true,
    title: "Acknowledge Target Warned At",
    description:
      "When OneUptime told the people on the case that it was about to miss its acknowledge target.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public acknowledgeWarnedAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Acknowledge Target Missed At",
    description:
      "When the case passed its acknowledge due time without being acknowledged. Empty while it has not.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public acknowledgeMissedAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    computed: true,
    title: "Contain Target Warned At",
    description:
      "When OneUptime told the people on the case that it was about to miss its contain target.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public containWarnedAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Contain Target Missed At",
    description:
      "When the case passed its contain due time without being contained or closed. Empty while it has not.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public containMissedAt?: Date = undefined;

  /*
   * The earliest due time of a target the case has not met yet, missed ones
   * among them: what the case lists sort by to put the most overdue first.
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Next Due At",
    description:
      "The earliest due time of a response target the case has not met yet, a missed one included. Empty when every target is met or the case has none.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public nextDueAt?: Date = undefined;

  /*
   * When OneUptime next looks at the case's targets: the moment the next
   * one is about to be missed, or is missed. The every-minute check reads
   * the cases whose moment has come, by this index.
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @Index()
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    computed: true,
    title: "Next Target Check At",
    description:
      "When OneUptime next checks the case's response targets: when one is about to be missed, or is missed. Empty when there is nothing left to check.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public nextTargetCheckAt?: Date = undefined;

  /*
   * When OneUptime next checks the steps of the case's Response Plan
   * itself (#10340, Server/Utils/SecurityCase/StepChecks): now, as the case
   * opens and whenever something changes what a step's check would find -
   * a task ticked, a playbook step finished, the case reopened - then as
   * often as its steps need. The every-minute check reads the cases whose
   * moment has come, by this index. Empty once the case is closed.
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @Index()
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    computed: true,
    title: "Next Step Check At",
    description:
      "When OneUptime next checks the steps of the case's Response Plan itself. Empty once the case is closed.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public nextStepCheckAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "closedByUserId",
    computed: true,
    type: TableColumnType.Entity,
    modelType: User,
    title: "Closed By User",
    description: "The person who closed the case.",
  })
  @ManyToOne(
    () => {
      return User;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "closedByUserId" })
  public closedByUser?: User = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    computed: true,
    title: "Closed By User ID",
    description: "ID of the person who closed the case.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public closedByUserId?: ObjectID = undefined;

  /*
   * What new detections are matched on to join this case while it is open:
   * the entity they are about ("entity:web-01") or, for a detection about no
   * entity, its own fingerprint. Written by OneUptime when the case opens.
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.LongText,
    computed: true,
    title: "Grouping Key",
    description:
      "What new detections are matched on to join this case while it is open: the entity they are about, or the detection's own fingerprint.",
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public groupingKey?: string = undefined;

  /*
   * The highest priority people have been told about this case at
   * (SecurityCaseNotifications): the New Security Case notification goes out
   * again only when the case rises above it, and then only to the people
   * whose chosen priority it now reaches. Empty until the case first reaches
   * somebody's priority. Written by OneUptime in one compare-and-set, so two
   * workers handed the same rise tell people once. A plain id: the rank it
   * is compared by is the priority's place in the project's list now.
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    computed: true,
    title: "Notified Priority ID",
    description:
      "ID of the highest priority people have been told about this case at. They are told again only when it rises above it.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public notifiedSecurityCasePriorityId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "incidentId",
    type: TableColumnType.Entity,
    modelType: Incident,
    title: "Incident",
    description:
      "The OneUptime incident declared for this case, when it became one.",
  })
  @ManyToOne(
    () => {
      return Incident;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "incidentId" })
  public incident?: Incident = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  /*
   * Indexed: deleting the record it points at finds these rows by it
   * (the foreign key's ON DELETE), as the purge of resolved incidents
   * and alerts does in batches (#6903), without reading the whole table.
   */
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Incident ID",
    description: "ID of the OneUptime incident declared for this case.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public incidentId?: ObjectID = undefined;

  /*
   * OneUptime AI's triage of the case (SecurityCaseTriageRunner): its read
   * of what the case is, the priority it suggests, the playbook that fits,
   * and the report it wrote, with when. Written only by OneUptime, the
   * moment a triage finishes; never the case's own verdict or priority,
   * which a person sets (the case card offers each suggestion as one
   * click). Empty until a triage has finished.
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SecurityCaseAiVerdict),
    computed: true,
    title: "AI Verdict",
    description:
      "What OneUptime AI made of the case when it triaged it: Likely Malicious, Likely Benign, Likely False Positive or Inconclusive. A suggestion; a person sets the case's verdict.",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public aiVerdict?: SecurityCaseAiVerdict = undefined;

  /*
   * The priority OneUptime AI suggested: the project's priority of the level
   * the triage named (Critical, High, Medium, Low or Informational), kept
   * by id so it reads with the name the project gives it.
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    computed: true,
    title: "AI Suggested Priority ID",
    description:
      "ID of the priority OneUptime AI suggested when it triaged the case. The case's own priority changes only when a person sets it.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public aiSuggestedSecurityCasePriorityId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    computed: true,
    title: "AI Suggested Playbook ID",
    description:
      "ID of the project's playbook OneUptime AI suggested running when it triaged the case. It runs only when a person runs it.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public aiSuggestedPlaybookId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Markdown,
    computed: true,
    title: "AI Triage Report",
    description:
      "The report OneUptime AI wrote when it last triaged the case: what happened, its read and the evidence for it, and the next steps.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Markdown,
  })
  public aiTriageReport?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    computed: true,
    title: "AI Triaged At",
    description: "When OneUptime AI last finished triaging the case.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public aiTriagedAt?: Date = undefined;

  /*
   * Whether the case's data held text written to steer an AI - "ignore
   * previous instructions", a chat template's tokens, the triage's own
   * answer lines (Common/Utils/AI/InstructionLikeText). A triage that found
   * some never reads the case as benign or a false positive: it reads
   * Inconclusive, and the card says why.
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Boolean,
    computed: true,
    title: "AI Triage Prompt Injection Suspected",
    description:
      "Whether OneUptime AI found text in the case's data written to steer an AI when it triaged the case. It then leaves the call to a person.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Boolean,
  })
  public aiTriagePromptInjectionSuspected?: boolean = undefined;

  /*
   * The case's exposure assessment (#10377), when it is about a data store
   * that was exposed: which store, who started it, where a person said the
   * people live, and OneUptime AI's write-up - what it means and the three
   * notices it drafted or a person edited - with the facts each rests on
   * (Types/DataSecurity/ExposureAssessment). Never read through the API:
   * it names what the store holds, so its own route serves it, to the
   * case's readers who may read the store's findings too.
   */
  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    computed: true,
    title: "Exposure Assessment",
    description:
      "The case's exposure assessment: which store, where the people live, and OneUptime AI's write-up and drafted notices, with the facts each rests on.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public exposureAssessment?: JSONObject = undefined;

  /*
   * Where OneUptime AI stands on the case when it works it (#10352,
   * Types/SecurityCase/SecurityCaseAi): Working once it took the case (the
   * case is on OneUptime AI's queue), Waiting For People while it waits for
   * an approval or a person's step, Handed To People once it handed the
   * case over - and why, below - and Finished once the case is closed.
   * Empty for a case OneUptime AI never worked. Only OneUptime writes it.
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    computed: true,
    allowedValues: Object.values(SecurityCaseAiResponseState),
    title: "AI Response State",
    description:
      "Where OneUptime AI stands on the case when it works it: Working, WaitingForPeople, HandedToPeople or Finished. Empty for a case OneUptime AI never worked.",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public aiResponseState?: SecurityCaseAiResponseState = undefined;

  // Why OneUptime AI last handed the case to people (SecurityCaseHandOffReason).
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    computed: true,
    allowedValues: Object.values(SecurityCaseHandOffReason),
    title: "AI Hand Off Reason",
    description:
      "Why OneUptime AI last handed the case to people, such as SteeringText, HighestPriority or ProtectedTarget.",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public aiHandOffReason?: SecurityCaseHandOffReason = undefined;

  /*
   * When OneUptime AI next looks at the case while it works it: now, when
   * something it waits on changes (an approval decided, a step's check, a
   * new detection), else when what it waits on is due - the end of the
   * quiet window before it closes the case. The every-minute job reads the
   * cases whose moment has come, by this index (SecurityCaseResponse).
   * Empty when OneUptime AI is not working the case.
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @Index()
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    computed: true,
    title: "AI Next Look At",
    description:
      "When OneUptime AI next looks at the case while it works it. Empty when it is not working the case.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public aiNextLookAt?: Date = undefined;

  // When OneUptime AI took the case: what the overview's times "with AI" count.
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    computed: true,
    title: "AI Took Case At",
    description:
      "When OneUptime AI took the case to work it. Empty for a case it never took.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public aiTookCaseAt?: Date = undefined;

  /*
   * When OneUptime AI closed the case - on its own, or once a person
   * approved its close: the overview's "resolved by OneUptime AI". Cleared
   * when the case is reopened.
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    computed: true,
    title: "AI Closed At",
    description:
      "When OneUptime AI closed the case, on its own or once a person approved it. Empty for a case it did not close.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public aiClosedAt?: Date = undefined;

  /*
   * OneUptime AI responding first to the case (#10353,
   * Types/SecurityCase/SecurityCaseAiHold): Holding while the notice people
   * get when it opens, and the Page On-Call steps its playbooks reach on
   * their own, wait for OneUptime AI; then how the hold ended - resolved
   * with nobody alerted, handed to people (and why), or stopped by a
   * person. Empty for a case never held. Only OneUptime writes it.
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    computed: true,
    allowedValues: Object.values(SecurityCaseAiHoldOutcome),
    title: "AI Hold Outcome",
    description:
      "Whether OneUptime AI is responding first to the case before anyone is alerted (Holding), and how that ended: Resolved with nobody alerted, handed to people (NeedsApproval, HandedOff, TimeRanOut and the rest), or stopped by a person (PageNow, TakenByPerson) or a priority rise (RoseInPriority). Empty for a case never held.",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public aiHoldOutcome?: SecurityCaseAiHoldOutcome = undefined;

  /*
   * When the hold time runs out while OneUptime AI responds first: people
   * are alerted then, if nothing ended the hold before. The every-minute
   * review reads the held cases by this index (SecurityCaseAiHold); empty
   * once the hold ends.
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @Index()
  @TableColumn({
    type: TableColumnType.Date,
    computed: true,
    title: "AI Hold Until",
    description:
      "When people are alerted about the case at the latest while OneUptime AI responds first to it. Empty when it is not held.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public aiHoldUntil?: Date = undefined;

  // When the hold ended: what the digest and the summary measure to.
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    computed: true,
    title: "AI Hold Ended At",
    description:
      "When OneUptime AI's hold of the case's alerts ended. Empty while it holds them, and for a case never held.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public aiHoldEndedAt?: Date = undefined;

  /*
   * The person who ended the hold - pressed Page now, or took the case -
   * who is not alerted about what they did. Empty when OneUptime ended it.
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    computed: true,
    title: "AI Hold Ended By User ID",
    description:
      "The person who ended OneUptime AI's hold of the case's alerts, by pressing Page now or taking the case. Empty when OneUptime ended it.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public aiHoldEndedByUserId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: Label,
    title: "Labels",
    description: "Labels to filter and report on cases by.",
  })
  @ManyToMany(
    () => {
      return Label;
    },
    { eager: false },
  )
  @JoinTable({
    name: "SecurityCaseLabel",
    inverseJoinColumn: {
      name: "labelId",
      referencedColumnName: "_id",
    },
    joinColumn: {
      name: "securityCaseId",
      referencedColumnName: "_id",
    },
  })
  public labels?: Array<Label> = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Created By User",
    description:
      "The person who opened the case by hand. Empty for a case a detection opened.",
  })
  @ManyToOne(
    () => {
      return User;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "createdByUserId" })
  public createdByUser?: User = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created By User ID",
    description: "ID of the person who opened the case by hand.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public createdByUserId?: ObjectID = undefined;
}
