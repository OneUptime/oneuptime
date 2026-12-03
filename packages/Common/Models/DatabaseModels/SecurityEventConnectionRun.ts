import Project from "./Project";
import User from "./User";
import SecurityEventConnection from "./SecurityEventConnection";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import ColumnLength from "../../Types/Database/ColumnLength";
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
import { JSONObject } from "../../Types/JSON";
import {
  SecurityEventConnectionRunStatus,
  SecurityEventConnectionRunType,
} from "../../Types/SecurityEvent/Connectors/SecurityEventConnectionDiagnostics";
import { Column, Entity, Index, JoinColumn, ManyToOne } from "typeorm";

const readPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.SecurityMember,
  Permission.SecurityViewer,
];

// Only the worker and the connection operations API write these records.
@EnableDocumentation()
@TableBillingAccessControl({
  create: PlanType.Free,
  read: PlanType.Free,
  update: PlanType.Free,
  delete: PlanType.Free,
})
@TenantColumn("projectId")
@CrudApiEndpoint(new Route("/security-event-connection-run"))
@Entity({ name: "SecurityEventConnectionRun" })
@Index(["projectId", "securityEventConnectionId", "createdAt"])
/*
 * The runs still in flight (SECURITY_EVENT_CONNECTION_RUN_ACTIVE_STATUSES),
 * by connection, then by when each was last written (#12204). Every minute
 * the stale-run sweep reads every project's runs in flight last written
 * over 20 minutes ago, and every enqueue, and every connection test's
 * schedule check, reads its connection's run in flight. Partial: a run
 * leaves it when it ends, so the reads cost a few rows however many runs
 * the table keeps.
 */
@Index(["securityEventConnectionId", "updatedAt"], {
  where: `"status" IN ('queued', 'running') AND "deletedAt" IS NULL`,
})
@TableMetadata({
  tableName: "SecurityEventConnectionRun",
  singularName: "Security Event Connection Run",
  pluralName: "Security Event Connection Runs",
  icon: IconProp.ShieldCheck,
  tableDescription:
    "History of connection tests, previews, scheduled polls and historical imports for security event connections. Credentials are never included.",
})
@TableAccessControl({
  create: [],
  read: readPermissions,
  update: [],
  delete: [],
})
export default class SecurityEventConnectionRun extends BaseModel {
  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    type: TableColumnType.Entity,
    modelType: Project,
    manyToOneRelationColumn: "projectId",
    title: "Project",
    description: "Project for this run.",
    required: true,
  })
  @ManyToOne(
    () => {
      return Project;
    },
    {
      eager: false,
      nullable: false,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "projectId" })
  public project?: Project = undefined;

  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Project ID",
    description: "ID of the project for this run.",
    required: true,
    canReadOnRelationQuery: true,
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    type: TableColumnType.Entity,
    modelType: SecurityEventConnection,
    manyToOneRelationColumn: "securityEventConnectionId",
    title: "Connection",
    description: "Connection for this run.",
    required: true,
  })
  @ManyToOne(
    () => {
      return SecurityEventConnection;
    },
    {
      eager: false,
      nullable: false,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "securityEventConnectionId" })
  public securityEventConnection?: SecurityEventConnection = undefined;

  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Connection ID",
    description: "ID of the connection for this run.",
    required: true,
    canReadOnRelationQuery: true,
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public securityEventConnectionId?: ObjectID = undefined;

  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    type: TableColumnType.Entity,
    modelType: User,
    manyToOneRelationColumn: "requestedByUserId",
    title: "Requested By",
    description: "The user who requested this run, when it was on demand.",
    required: false,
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
  @JoinColumn({ name: "requestedByUserId" })
  public requestedByUser?: User = undefined;

  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Requested By ID",
    description: "ID of the user who requested this run.",
    required: false,
    canReadOnRelationQuery: true,
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public requestedByUserId?: ObjectID = undefined;

  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    type: TableColumnType.ShortText,
    required: true,
    title: "Operation",
    description: "Operation of this connection run.",
    canReadOnRelationQuery: true,
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: false,
  })
  public type?: SecurityEventConnectionRunType = undefined;

  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    type: TableColumnType.ShortText,
    required: true,
    title: "Status",
    description: "Status of this connection run.",
    canReadOnRelationQuery: true,
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: false,
  })
  public status?: SecurityEventConnectionRunStatus = undefined;

  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    title: "Started At",
    description: "When this run started.",
    canReadOnRelationQuery: true,
  })
  @Column({ type: ColumnType.Date, nullable: true })
  public startedAt?: Date = undefined;

  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    title: "Completed At",
    description: "When this run completed.",
    canReadOnRelationQuery: true,
  })
  @Column({ type: ColumnType.Date, nullable: true })
  public completedAt?: Date = undefined;

  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    title: "Request",
    description:
      "Validated operation and selected time range. Contains no credentials.",
  })
  @Column({ type: ColumnType.JSON, nullable: true })
  public request?: JSONObject = undefined;

  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    title: "Result",
    description:
      "Counts, requested time range, checks and a bounded preview of records.",
  })
  @Column({ type: ColumnType.JSON, nullable: true })
  public result?: JSONObject = undefined;

  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    required: false,
    title: "Error",
    description: "The run failure with credentials redacted.",
  })
  @Column({ type: ColumnType.VeryLongText, nullable: true })
  public error?: string = undefined;
}
