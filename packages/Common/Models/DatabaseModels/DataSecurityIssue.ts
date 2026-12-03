import ServerOwned from "../../Types/Database/ServerOwned";
import Alert from "./Alert";
import DataSecurityIssueGroup from "./DataSecurityIssueGroup";
import DataStore from "./DataStore";
import Incident from "./Incident";
import Project from "./Project";
import SecurityCase from "./SecurityCase";
import Team from "./Team";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import ColumnType from "../../Types/Database/ColumnType";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import EnableMCP from "../../Types/Database/EnableMCP";
import EnableAuditLog from "../../Types/Database/EnableAuditLog";
import EnableWorkflow from "../../Types/Database/EnableWorkflow";
import SecuritySeverity from "../../Types/SecuritySeverity";
import DataSecurityIssueStatus from "../../Types/DataSecurity/DataSecurityIssueStatus";
import DataSecurityIssueResolution from "../../Types/DataSecurity/DataSecurityIssueResolution";
import ColumnLength from "../../Types/Database/ColumnLength";
import { DataSecurityAiVerdict } from "../../Types/DataSecurity/DataSecurityIssueAnalysis";
import { JSONArray, JSONObject } from "../../Types/JSON";
import { Column, Entity, Index, JoinColumn, ManyToOne } from "typeorm";

/*
 * One failing check on one store
 * (Types/DataSecurity/DataSecurityCheckCatalog): what is wrong, the
 * evidence, how severe it is for this store's data, and its risk score with
 * every factor that went into it.
 *
 * OneUptime opens, updates and resolves issues as checks run
 * (DataSecurityIssueReconciler); one row per store and check, however often
 * it fails. People assign an issue, accept its risk with a reason and an
 * expiry date, mark it resolved to ask for a re-check, or say it is not an
 * issue at all.
 */
const readPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.SecurityMember,
  Permission.SecurityViewer,
  Permission.ReadDataSecurityIssue,
];

const createPermissions: Array<Permission> = [];

const updatePermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.SecurityMember,
  Permission.EditDataSecurityIssue,
];

const deletePermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.DeleteDataSecurityIssue,
];

// Columns OneUptime writes; people read them.
const serverWrittenColumnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: [],
  read: readPermissions,
  update: [],
};

const createOnlyColumnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: createPermissions,
  read: readPermissions,
  update: [],
};

/*
 * Columns OneUptime keeps for its own work, read through no CRUD route:
 * OneUptime AI's analysis, which its own route serves to each reader with
 * only what they may read.
 */
const hiddenColumnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: [],
  read: [],
  update: [],
};

// Columns OneUptime sets when it creates the row, and people change after.
const peopleEditableColumnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: [],
  read: readPermissions,
  update: updatePermissions,
};

@EnableDocumentation()
@EnableMCP()
@EnableAuditLog()
@EnableWorkflow({
  create: true,
  delete: true,
  update: true,
  read: true,
})
@TableBillingAccessControl({
  create: PlanType.Free,
  read: PlanType.Free,
  update: PlanType.Free,
  delete: PlanType.Free,
})
@TenantColumn("projectId")
@CrudApiEndpoint(new Route("/data-security-issue"))
@Entity({
  name: "DataSecurityIssue",
})
@TableMetadata({
  tableName: "DataSecurityIssue",
  singularName: "Data Security Issue",
  pluralName: "Data Security Issues",
  // The Issues menu entry's icon: the triangle is an incident's.
  icon: IconProp.ShieldExclamation,
  tableDescription:
    "Everything wrong with a store that a check found, ranked by risk: what is wrong, why it matters, how to fix it, and who owns it.",
})
@TableAccessControl({
  create: createPermissions,
  read: readPermissions,
  update: updatePermissions,
  delete: deletePermissions,
})
@Index(["projectId", "issueKey"], { unique: true })
@Index(["projectId", "status", "severity"])
@Index(["projectId", "riskScore"])
export default class DataSecurityIssue extends BaseModel {
  @ColumnAccessControl(createOnlyColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to the project this issue belongs to.",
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

  @ColumnAccessControl(createOnlyColumnAccess)
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of the project this issue belongs to.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "dataStoreId",
    type: TableColumnType.Entity,
    modelType: DataStore,
    title: "Data Store",
    description: "Relation to the store the issue is on.",
  })
  @ManyToOne(
    () => {
      return DataStore;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "dataStoreId" })
  public dataStore?: DataStore = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Data Store ID",
    description: "The store the issue is on.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public dataStoreId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.LongText,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Issue Key",
    description:
      "The store and check, which identify the issue within the project.",
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: false,
  })
  public issueKey?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Check",
    description: "The check that failed.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: false,
  })
  public checkId?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Group",
    description:
      "The check's group: Exposure, Encryption, Recovery, Visibility, Access, Data hygiene, Telemetry, Residency or AI.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public checkGroup?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.LongText,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Title",
    description: "What is wrong, in a few words.",
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: false,
  })
  public title?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.LongText,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Evidence",
    description: "What the check saw, in one sentence.",
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: true,
  })
  public evidence?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @Index()
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SecuritySeverity),
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Severity",
    description:
      "How severe the issue is for this store's data: Critical, High, Medium or Low.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: false,
  })
  public severity?: SecuritySeverity = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Number,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Risk Score",
    description:
      "Orders issues inside a severity, from 0 to 100: severity, exposure, volume, recent activity and production.",
    defaultValue: 0,
    isDefaultValueColumn: true,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    default: 0,
  })
  public riskScore?: number = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    computed: true,
    title: "Risk Factors",
    description: "Each part of the risk score, with its points.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public riskFactors?: JSONArray = undefined;

  @ColumnAccessControl(peopleEditableColumnAccess)
  @Index()
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(DataSecurityIssueStatus),
    required: true,
    canReadOnRelationQuery: true,
    title: "Status",
    description: "Open, Accepted, Resolved or Not an issue.",
    defaultValue: "Open",
    isDefaultValueColumn: true,
    serverOwned: ServerOwned.Shared,
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: false,
    default: "Open",
  })
  public status?: DataSecurityIssueStatus = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    computed: true,
    title: "Data Types",
    description:
      "The sensitive data types the store holds, which make the issue as severe as it is.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public dataTypeIds?: Array<string> = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    computed: true,
    title: "Frameworks",
    description: "The framework requirements the check is evidence for.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public frameworks?: JSONArray = undefined;

  @ColumnAccessControl(peopleEditableColumnAccess)
  @TableColumn({
    type: TableColumnType.LongText,
    required: false,
    canReadOnRelationQuery: true,
    title: "Why Accepted",
    description: "Why the risk was accepted.",
    serverOwned: ServerOwned.Shared,
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: true,
  })
  public acceptedReason?: string = undefined;

  @ColumnAccessControl(peopleEditableColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    canReadOnRelationQuery: true,
    title: "Accepted Until",
    description: "When an accepted issue opens again if its check still fails.",
    serverOwned: ServerOwned.Shared,
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public acceptedUntil?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "acceptedByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Accepted By",
    description: "Relation to the person who accepted the risk.",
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
  @JoinColumn({ name: "acceptedByUserId" })
  public acceptedByUser?: User = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Accepted By ID",
    description: "The person who accepted the risk.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public acceptedByUserId?: ObjectID = undefined;

  @ColumnAccessControl(peopleEditableColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "assignedToUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Assigned To User",
    description: "Relation to the person working on the issue.",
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

  @ColumnAccessControl(peopleEditableColumnAccess)
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Assigned To User ID",
    description: "The person working on the issue.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public assignedToUserId?: ObjectID = undefined;

  @ColumnAccessControl(peopleEditableColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "assignedToTeamId",
    type: TableColumnType.Entity,
    modelType: Team,
    title: "Assigned To Team",
    description: "Relation to the team working on the issue.",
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

  @ColumnAccessControl(peopleEditableColumnAccess)
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Assigned To Team ID",
    description: "The team working on the issue.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public assignedToTeamId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "securityCaseId",
    type: TableColumnType.Entity,
    modelType: SecurityCase,
    title: "Security Case",
    description: "Relation to the security case opened for the issue.",
  })
  @ManyToOne(
    () => {
      return SecurityCase;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "securityCaseId" })
  public securityCase?: SecurityCase = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Security Case ID",
    description: "The security case opened for the issue, if any.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public securityCaseId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "alertId",
    type: TableColumnType.Entity,
    modelType: Alert,
    title: "Alert",
    description: "Relation to the alert raised for the issue.",
  })
  @ManyToOne(
    () => {
      return Alert;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "alertId" })
  public alert?: Alert = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Alert ID",
    description: "The alert raised for the issue, if any.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public alertId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "incidentId",
    type: TableColumnType.Entity,
    modelType: Incident,
    title: "Incident",
    description: "Relation to the incident declared for the issue.",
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
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Incident ID",
    description: "The incident declared for the issue, if any.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public incidentId?: ObjectID = undefined;

  /*
   * The group of issues of the same check whose stores share what made
   * them (#10370), so the cause is fixed once. Written by the grouping;
   * kept once the issue resolves, so the group says how many are fixed.
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "dataSecurityIssueGroupId",
    type: TableColumnType.Entity,
    modelType: DataSecurityIssueGroup,
    title: "Data Security Issue Group",
    description:
      "Relation to the group of issues one mistake made that this issue is in, if any.",
  })
  @ManyToOne(
    () => {
      return DataSecurityIssueGroup;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "dataSecurityIssueGroupId" })
  public dataSecurityIssueGroup?: DataSecurityIssueGroup = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Data Security Issue Group ID",
    description:
      "The group of issues of the same check whose stores share what made them, so the cause is fixed once: one pull request, or one approval. Empty for an issue in no group.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public dataSecurityIssueGroupId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "First Detected At",
    description: "When the check first failed.",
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
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Last Detected At",
    description: "When the check last failed.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public lastDetectedAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Resolved At",
    description: "When the check last passed after failing.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public resolvedAt?: Date = undefined;

  /*
   * How a resolved issue was resolved (#10368): fixed in code, in
   * infrastructure code or from here, contained at ingest, its check
   * passing, a person, its check no longer run, or its store archived -
   * and the facts behind it: the pull request, the version that shipped it
   * and when production proved it, the rules that contain a leak, the
   * response action. Written by OneUptime as the issue resolves, and
   * cleared when it opens again.
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    allowedValues: Object.values(DataSecurityIssueResolution),
    title: "Resolution",
    description:
      "How a resolved issue was resolved: FixedInCode, FixedInInfrastructureCode, FixedFromHere, ContainedAtIngest (a scrub rule hides the data at ingest, but the code still writes it), CheckPassed, ResolvedByPerson, NoLongerChecked or StoreArchived. Empty while the issue is not resolved.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public resolution?: DataSecurityIssueResolution = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    computed: true,
    title: "Resolution Details",
    description:
      "The facts behind the resolution: the pull request that fixed it, the version that shipped it and when production verified it; the scrub rules that contain it; the response action that fixed it; or who resolved it.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public resolutionDetails?: JSONObject = undefined;

  /*
   * A change made to fix the open issue, waiting for its check to pass: a
   * response action that changed the store, so its check passing then
   * resolves it as fixed from here. OneUptime's own bookkeeping, read
   * through no CRUD route.
   */
  @ColumnAccessControl(hiddenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    computed: true,
    title: "Pending Resolution",
    description:
      "A change made to fix the open issue that waits for its check to pass: the response action that changed the store.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public pendingResolution?: JSONObject = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Number,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Times Reopened",
    description: "How many times the issue opened again after it was resolved.",
    defaultValue: 0,
    isDefaultValueColumn: true,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    default: 0,
  })
  public reopenCount?: number = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Re-check Requested At",
    description: "When a person last asked for the store to be checked again.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public recheckRequestedAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Boolean,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Owner Notified",
    description: "Whether the store's owners were told about the issue.",
    defaultValue: false,
    isDefaultValueColumn: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public isOwnerNotified?: boolean = undefined;

  /*
   * Why a person said it is not an issue (#10369): asked for when they say
   * so, as Accept Risk asks why, and cleared when it opens again. OneUptime
   * AI learns from these reasons which findings are noise (#10372).
   */
  @ColumnAccessControl(peopleEditableColumnAccess)
  @TableColumn({
    type: TableColumnType.LongText,
    required: false,
    canReadOnRelationQuery: true,
    title: "Why Not an Issue",
    description: "Why a person said the finding was wrong.",
    serverOwned: ServerOwned.Shared,
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: true,
  })
  public notAnIssueReason?: string = undefined;

  /*
   * OneUptime AI's analysis of the issue (#10369): its verdict, which lists
   * filter by, and the analysis itself - the four lines and the facts each
   * rests on - which only its own route serves, leaving out each fact the
   * reader may not read (Server/Utils/AI/DataSecurity/
   * DataSecurityIssueAnalysisReader). Written by OneUptime alone; nothing
   * here changes the issue's status or severity.
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    allowedValues: Object.values(DataSecurityAiVerdict),
    title: "OneUptime AI Verdict",
    description:
      "OneUptime AI's verdict on the issue: Real, Likely by design, Likely a wrong finding, or Cannot tell. A person decides what to do with it.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public aiVerdict?: DataSecurityAiVerdict = undefined;

  @ColumnAccessControl(hiddenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    computed: true,
    title: "OneUptime AI Analysis",
    description:
      "OneUptime AI's analysis and the facts it rests on. Read through the issue's analysis route, which leaves out what the reader may not read.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public aiAnalysis?: JSONObject = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "OneUptime AI Analyzed At",
    description: "When OneUptime AI last wrote its analysis of the issue.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public aiAnalyzedAt?: Date = undefined;

  // What the analysis was written from, hashed: the same input is not analyzed again.
  @ColumnAccessControl(hiddenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    computed: true,
    title: "OneUptime AI Analysis Input Hash",
    description:
      "The hash of what the analysis was written from. An evaluation with the same input makes no new model call.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public aiAnalysisInputHash?: string = undefined;

  // The AI Logs row of the model call that wrote it: its model, tokens and cost.
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "OneUptime AI Analysis Log ID",
    description:
      "The AI Logs row of the model call that wrote the analysis: which model, its tokens and its cost.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public aiAnalysisLlmLogId?: ObjectID = undefined;

  /*
   * The Code task whose pull request fixes the issue in code (#10367): Fix
   * with AI's, or the one pull request that stops a service writing all of
   * its telemetry leaks - which every issue it fixes keeps. Its first run's
   * id, no relation: a run is read by every Project Member and Viewer, and
   * its pull request is read with Code's own rules (DataSecurityIssueCodeFix).
   * #10368 follows it to production once it merges. The newest asked for
   * wins; kept once the issue resolves.
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Code Fix Task ID",
    description:
      "The Code task whose pull request fixes this issue in code: Fix with AI's, or the one that stops its service writing its telemetry leaks. Empty until a fix is asked for.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public codeFixTaskId?: ObjectID = undefined;
}
