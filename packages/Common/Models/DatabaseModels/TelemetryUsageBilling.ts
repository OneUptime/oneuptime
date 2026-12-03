import Project from "./Project";
import Service from "./Service";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import ColumnLength from "../../Types/Database/ColumnLength";
import ColumnType from "../../Types/Database/ColumnType";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import Decimal from "../../Types/Decimal";
import IconProp from "../../Types/Icon/IconProp";
import ProductType from "../../Types/MeteredPlan/ProductType";
import ServiceType from "../../Types/Telemetry/ServiceType";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import {
  PROJECT_TELEMETRY_USAGE_READ_PERMISSIONS,
  PROJECT_USAGE_READ_PERMISSIONS,
} from "../../Utils/Project/ProjectBilling";
import { Column, Entity, Index, JoinColumn, ManyToOne } from "typeorm";

export const DEFAULT_RETENTION_IN_DAYS: number = 15;

/*
 * Who reads a usage row: how much telemetry a resource sent on a day, and
 * how long it is kept, are read by everyone who reads the project's
 * telemetry; what it cost only by those who read billing (both lists:
 * Utils/Project/ProjectBilling). A server without billing counts usage too,
 * at no cost, so the rows are not billing data alone.
 */
const USAGE_READ_PERMISSIONS: ReadonlyArray<Permission> =
  PROJECT_TELEMETRY_USAGE_READ_PERMISSIONS;
const COST_READ_PERMISSIONS: ReadonlyArray<Permission> =
  PROJECT_USAGE_READ_PERMISSIONS;

@TenantColumn("projectId")
@TableAccessControl({
  create: [],
  read: [...USAGE_READ_PERMISSIONS],
  delete: [],
  update: [],
})
@CrudApiEndpoint(new Route("/telemetry-usage-billing"))
@TableMetadata({
  tableName: "TelemetryUsageBilling",
  singularName: "Telemetry Usage Billing",
  pluralName: "Telemetry Usage Billings",
  icon: IconProp.Billing,
  tableDescription:
    "How much telemetry (logs, metrics, traces and exceptions, profiles, session replays and security events) each resource of a project sent on each UTC day, how long it is kept and, where billing is on, what it cost.",
})
/*
 * The usage pages read a range of days (Project Settings > Telemetry & APM >
 * Usage, and every project at once in the Admin Dashboard), and the daily
 * cleanup deletes the days past their retention: all by createdAt, which is
 * the UTC day the usage is for.
 */
@Index(["createdAt"])
/*
 * Whether a project has usage staged for a day of the staging window: the
 * daily usage report asks it of each page of projects before it visits any
 * (ee MeteredReportVisits, #12340), and reads only the project's rows of
 * those days, not every row it ever had.
 */
@Index(["projectId", "createdAt"])
/*
 * The usage never reported that costs something: the daily usage report
 * visits each project that holds any (ee MeteredReportVisits, #12340). It
 * holds few rows, as usage is reported the day it is staged, and none where
 * billing is off.
 */
@Index(["projectId"], {
  where:
    '"isReportedToBillingProvider" = false AND "totalCostInUSD" > 0 AND "deletedAt" IS NULL',
})
@Entity({
  name: "TelemetryUsageBilling",
})
export default class TelemetryUsageBilling extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [...USAGE_READ_PERMISSIONS],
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
    create: [],
    read: [...USAGE_READ_PERMISSIONS],
    update: [],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of your OneUptime Project in which this object belongs",
    example: "5f8b9c0d-e1a2-4b3c-8d5e-6f7a8b9c0d1e",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [...USAGE_READ_PERMISSIONS],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Day",
    description: "Day of the month this usage billing was generated for",
    example: "12-12-2025",
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public day?: string = undefined; // this is of format DD-MM-YYYY

  @ColumnAccessControl({
    create: [],
    read: [...USAGE_READ_PERMISSIONS],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(ProductType),
    canReadOnRelationQuery: true,
    title: "Product Type",
    description: "Product Type this usage billing was generated for",
    example: "Logs",
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public productType?: ProductType = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ManageProjectBilling,
    ],
    read: [...USAGE_READ_PERMISSIONS],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Retain Telemetry Data For Days",
    description: "Number of days to retain telemetry data for this service.",
    defaultValue: DEFAULT_RETENTION_IN_DAYS,
    example: 30,
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
    unique: false,
    default: DEFAULT_RETENTION_IN_DAYS,
  })
  public retainTelemetryDataForDays?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [...USAGE_READ_PERMISSIONS],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Number,
    canReadOnRelationQuery: true,
    title: "Data Ingested (in GB)",
    description: "Data Ingested in GB this usage billing was generated for",
    example: 125.5,
  })
  @Column({
    nullable: false,
    type: ColumnType.Decimal,
    transformer: Decimal.getDatabaseTransformer(),
  })
  public dataIngestedInGB?: Decimal = undefined;

  /*
   * How much of a Traces or Logs row's data was exceptions (issues #6356,
   * #6590). An exception is billed with the product it was found in
   * (ExceptionSource): Traces sum the span rows and the exceptions found in
   * spans, Logs the log rows and the exceptions found in logs. So
   * dataIngestedInGB keeps that sum - what the row is billed for, and the
   * only figure its cost is worked out from - and this says how much of it
   * the exceptions were, for the usage pages to show apart. It is never
   * billed and never adds to anything: the exceptions are inside
   * dataIngestedInGB already.
   *
   * Empty on every other product's row, and on a row counted before the
   * exceptions were counted apart: its exceptions stay inside Traces.
   */
  @ColumnAccessControl({
    create: [],
    read: [...USAGE_READ_PERMISSIONS],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    canReadOnRelationQuery: true,
    title: "Exceptions Ingested (in GB)",
    description:
      "How much of the data ingested was exceptions. Set on a Traces row, which is billed for its spans and the exceptions found in them, and on a Logs row, which is billed for its log records and the exceptions found in them; empty on a row counted before exceptions were counted apart.",
    example: 2.5,
  })
  @Column({
    nullable: true,
    type: ColumnType.Decimal,
    transformer: Decimal.getDatabaseTransformer(),
  })
  public exceptionDataIngestedInGB?: Decimal = undefined;

  @ColumnAccessControl({
    create: [],
    read: [...COST_READ_PERMISSIONS],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Number,
    canReadOnRelationQuery: true,
    title: "Total Cost in USD",
    description: "Total Cost in USD this usage billing was generated for",
    example: 45.99,
  })
  @Column({
    nullable: false,
    type: ColumnType.Decimal,
    transformer: Decimal.getDatabaseTransformer(),
  })
  public totalCostInUSD?: Decimal = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    canReadOnRelationQuery: true,
    title: "Reported to Billing Provider",
    description:
      "Whether this usage billing was reported to billing provider or not (eg Stripe)",
    example: true,
  })
  @Column({
    nullable: false,
    type: ColumnType.Boolean,
    default: false,
  })
  public isReportedToBillingProvider?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [...USAGE_READ_PERMISSIONS],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "primaryEntityId",
    type: TableColumnType.Entity,
    modelType: Service,
    title: "Service",
    description: "Relation to Service Resource in which this object belongs",
    example: "d4e5f6a7-b8c9-0123-def1-234567890123",
  })
  @ManyToOne(
    () => {
      return Service;
    },
    {
      eager: false,
      nullable: true,
      /*
       * No DB-level foreign key. Telemetry that arrives without a
       * service.name is metered against a synthetic "unattributed"
       * bucket whose primaryEntityId is the projectId (ServiceType.Unknown),
       * which has no matching Service row — a FK would reject those
       * billing rows. The relation is kept for read-side joins; it
       * resolves to null for the unattributed bucket and the UI renders
       * a synthetic "Unknown Service" in its place.
       */
      createForeignKeyConstraints: false,
    },
  )
  @JoinColumn({ name: "primaryEntityId" })
  public service?: Service = undefined;

  @ColumnAccessControl({
    create: [],
    read: [...USAGE_READ_PERMISSIONS],
    update: [],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    title: "Service ID",
    description: "ID of your Service resource where this object belongs",
    example: "d4e5f6a7-b8c9-0123-def1-234567890123",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public primaryEntityId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [...USAGE_READ_PERMISSIONS],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(ServiceType),
    canReadOnRelationQuery: true,
    title: "Service Type",
    description:
      "Resource type that produced this telemetry (e.g. OpenTelemetry service, Host, DockerHost, KubernetesCluster, or Unknown for unattributed telemetry).",
    example: "OpenTelemetry",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public primaryEntityType?: ServiceType = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    canReadOnRelationQuery: true,
    title: "Reported to Billing Provider At",
    description:
      "When this usage billing was reported to billing provider or not (eg Stripe)",
    example: "2025-12-12T10:00:00.000Z",
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public reportedToBillingProviderAt?: Date = undefined;

  /*
   * The usage report this row was claimed for: set, with
   * isReportedToBillingProvider, by the one statement that claims a
   * report's rows before the payment provider is written to, and cleared
   * again if the provider refuses the write. It is the idempotency key of
   * the provider's usage record, so a row can always be traced to the
   * charge it is in (TelemetryMeteredPlan, #12373).
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ObjectID,
    title: "Billing Report ID",
    description:
      "The usage report to the billing provider (eg Stripe) this usage was claimed for. It is the idempotency key of the usage record written to the provider.",
    example: "b3c4d5e6-f7a8-4b9c-8d0e-1f2a3b4c5d6e",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public billingReportId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [...USAGE_READ_PERMISSIONS],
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
    create: [],
    read: [...USAGE_READ_PERMISSIONS],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created by User ID",
    description:
      "User ID who created this object (if this object was created by a User)",
    example: "a1b2c3d4-e5f6-7890-abcd-ef1234567890",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public createdByUserId?: ObjectID = undefined;
}
