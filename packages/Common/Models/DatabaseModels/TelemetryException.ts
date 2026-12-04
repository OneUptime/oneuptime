import Project from "./Project";
import User from "./User";
import Team from "./Team";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import OwnedThrough from "../../Types/Database/AccessControl/OwnedThrough";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import ColumnLength from "../../Types/Database/ColumnLength";
import ColumnType from "../../Types/Database/ColumnType";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import ServerOwned from "../../Types/Database/ServerOwned";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import ErrorClass from "../../Types/Telemetry/ErrorClass";
import { ExceptionAIExplanation } from "../../Types/Telemetry/ExceptionAIExplanation";
import ServiceType from "../../Types/Telemetry/ServiceType";
import { Column, Entity, Index, JoinColumn, ManyToOne } from "typeorm";
import DatabaseBaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Service from "./Service";
import Host from "./Host";
import DockerHost from "./DockerHost";
import PodmanHost from "./PodmanHost";
import KubernetesCluster from "./KubernetesCluster";
import ServerlessFunction from "./ServerlessFunction";
import CloudResource from "./CloudResource";
import RumApplication from "./RumApplication";
import DatabaseServer from "./DatabaseServer";

@EnableDocumentation()
@TenantColumn("projectId")
@TableAccessControl({
  create: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.CreateTelemetryException,
  ],
  read: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.Viewer,
    Permission.TelemetryAdmin,
    Permission.TelemetryMember,
    Permission.TelemetryViewer,
    Permission.ReadTelemetryException,
  ],
  delete: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.DeleteTelemetryException,
  ],
  update: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.EditTelemetryException,
  ],
})
@CrudApiEndpoint(new Route("/telemetry-exception"))
@TableMetadata({
  tableName: "TelemetryException",
  singularName: "Exception",
  pluralName: "Exceptions",
  icon: IconProp.Error,
  tableDescription:
    "List of all Telemetry Exceptions created for the telemetry service for this OneUptime project and it's status.",
})
/*
 * primaryEntityId is polymorphic (see the column below) — it may reference a
 * Service, Host, DockerHost or KubernetesCluster, or be the projectId for
 * unattributed (Unknown) telemetry. Owned scope unions ownership across all
 * of those resource types, and includeProjectScope lets in-project users
 * see the unattributed bucket (which has no owner resource).
 */
@OwnedThrough(
  "primaryEntityId",
  [
    Service,
    Host,
    DockerHost,
    PodmanHost,
    KubernetesCluster,
    ServerlessFunction,
    CloudResource,
    RumApplication,
    DatabaseServer,
  ],
  {
    includeProjectScope: true,
  },
)
@Entity({
  name: "TelemetryException",
})
@Index(["projectId", "isResolved", "isArchived"]) // Exceptions dashboard counts/filters
/*
 * Composite uniqueness on the dedup key used by the OTel traces ingest
 * batched upsert. The ingest path collapses every exception event in a
 * worker batch into a single INSERT … ON CONFLICT (projectId,
 * primaryEntityId, fingerprint) DO UPDATE statement; this index is what makes
 * that conflict target resolvable and stops two concurrent workers from
 * racing the old findOneBy + update path into duplicate rows or lost
 * occuranceCount increments.
 */
@Index(["projectId", "primaryEntityId", "fingerprint"], { unique: true })
/*
 * The merged exceptions of a project by fingerprint: what ingest looks a
 * batch's fingerprints up in, so an occurrence of a merged exception is
 * counted on the one it was merged into too (ExceptionUtil). Partial, so it
 * holds the few merged rows only.
 */
@Index(["projectId", "fingerprint"], {
  where: '"mergedIntoTelemetryExceptionId" IS NOT NULL',
})
/*
 * The former fingerprints of an exception (#10619) and the exceptions a
 * scrub rule split from one (#10618), by its id: what deleting it reads, and
 * what an unmerge brings back with it. Partial, so each holds those few rows.
 */
@Index(["formerFingerprintOfTelemetryExceptionId"], {
  where: '"formerFingerprintOfTelemetryExceptionId" IS NOT NULL',
})
@Index(["splitFromTelemetryExceptionId"], {
  where: '"splitFromTelemetryExceptionId" IS NOT NULL',
})
/*
 * Deleting a user unassigns the exceptions assigned to them (ON DELETE SET
 * NULL), and the database finds those by this: without an index it read
 * every exception, inside the delete (#12212). Partial, so an exception
 * assigned to no one costs no entry.
 */
@Index(["assignToUserId"], {
  where: '"assignToUserId" IS NOT NULL',
})
/*
 * What an exception group's first occurrence gives it - its type, message
 * and stack trace, when and in which release and environment it was first
 * and last seen, how many times - a create gives (ServerOwned.AfterCreate):
 * ingest, which makes nearly every group and writes them with its own SQL,
 * or a create through the API that starts a group, as the exception pages'
 * end-to-end suite does. Ingest moves the counts and times on from there.
 * Whether a group is resolved or archived is a person's and OneUptime's both
 * (ServerOwned.Shared, #10052).
 */
export default class TelemetryException extends DatabaseBaseModel {
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateTelemetryException,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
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
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateTelemetryException,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [],
  })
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

  /*
   * primaryEntityId is polymorphic (disambiguated by primaryEntityType, mirroring the
   * ClickHouse ExceptionInstance rows): it can be a real Service, a Host /
   * DockerHost / KubernetesCluster id, or the projectId for unattributed
   * (Unknown) telemetry. There is intentionally NO @ManyToOne(Service)
   * relation — a Service join would only resolve OpenTelemetry rows and
   * silently null out everything else. The read side resolves primaryEntityId +
   * primaryEntityType to a resource per type (TelemetryServiceUtil) instead.
   */
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateTelemetryException,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditTelemetryException,
    ],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    title: "Service ID",
    description:
      "ID of the resource this exception belongs to (Service / Host / DockerHost / KubernetesCluster, or the projectId for unattributed telemetry — disambiguated by primaryEntityType).",
    example: "d4e5f6a7-b8c9-0123-def1-234567890123",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public primaryEntityId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateTelemetryException,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(ServiceType),
    canReadOnRelationQuery: true,
    title: "Service Type",
    description:
      "Resource type that produced this exception (e.g. OpenTelemetry service, Host, DockerHost, KubernetesCluster, or Unknown for unattributed telemetry).",
    example: "OpenTelemetry",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public primaryEntityType?: ServiceType = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateTelemetryException,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditTelemetryException,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    /*
     * Readable through a relation, with the type: together they name the
     * exception an activity entry was merged into or out of
     * (EXCEPTION_ACTIVITY_SELECT). Only the exception's own activity and its
     * merged-into link join to it, both read by exactly the exception's readers.
     */
    canReadOnRelationQuery: true,
    title: "Exception Message",
    description: "Exception message that was thrown by the telemetry service",
    example: "NullPointerException: Cannot read property 'id' of null",
    serverOwned: ServerOwned.AfterCreate,
  })
  @Column({
    nullable: true,
    type: ColumnType.VeryLongText,
  })
  public message?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateTelemetryException,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditTelemetryException,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    canReadOnRelationQuery: false,
    title: "Stack Trace",
    description:
      "Stack trace of the exception that was thrown by the telemetry service",
    example:
      "at getUserData (/app/src/services/user.js:42:15)\nat processRequest (/app/src/controllers/user.js:89:20)",
    serverOwned: ServerOwned.AfterCreate,
  })
  @Column({
    nullable: true,
    type: ColumnType.VeryLongText,
  })
  public stackTrace?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateTelemetryException,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditTelemetryException,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    /*
     * Readable through a relation, with the message: together they name the
     * exception an activity entry was merged into or out of
     * (EXCEPTION_ACTIVITY_SELECT). Only the exception's own activity and its
     * merged-into link join to it, both read by exactly the exception's readers.
     * Its stack trace and fingerprint stay off relations.
     */
    canReadOnRelationQuery: true,
    title: "Exception Type",
    description:
      "Type of the exception that was thrown by the telemetry service",
    example: "NullPointerException",
    serverOwned: ServerOwned.AfterCreate,
  })
  @Column({
    nullable: true,
    type: ColumnType.VeryLongText,
  })
  public exceptionType?: string = undefined;

  @Index()
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateTelemetryException,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditTelemetryException,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: false,
    title: "Finger Print",
    description:
      "Finger print of the exception that was thrown by the telemetry service",
    example: "a8b7c6d5e4f3g2h1",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public fingerprint?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateTelemetryException,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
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
  @ManyToOne(
    () => {
      return User;
    },
    {
      eager: false,
      nullable: true,
      createForeignKeyConstraints: false,
    },
  )
  @JoinColumn({ name: "createdByUserId" })
  public createdByUser?: User = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateTelemetryException,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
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
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public createdByUserId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateTelemetryException,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditTelemetryException,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Marked as Resolved At",
    description:
      "When this exception was last resolved. Empty while it is unresolved.",
    example: "2025-12-12T14:30:00.000Z",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
    unique: false,
  })
  public markedAsResolvedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateTelemetryException,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditTelemetryException,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Marked as Archived At",
    description:
      "When this exception was last archived. Empty while it is not archived.",
    example: "2025-12-12T15:45:00.000Z",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
    unique: false,
  })
  public markedAsArchivedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateTelemetryException,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditTelemetryException,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "First Seen At",
    description: "When the earliest occurrence of this exception happened.",
    example: "2025-12-10T08:15:00.000Z",
    serverOwned: ServerOwned.AfterCreate,
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
    unique: false,
  })
  public firstSeenAt?: Date = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateTelemetryException,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditTelemetryException,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Last Seen At",
    description: "When the latest occurrence of this exception happened.",
    example: "2025-12-12T16:20:00.000Z",
    serverOwned: ServerOwned.AfterCreate,
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
    unique: false,
  })
  public lastSeenAt?: Date = undefined;

  // assign to.
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateTelemetryException,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditTelemetryException,
    ],
  })
  @TableColumn({
    manyToOneRelationColumn: "assignToUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Assign to User",
    description: "Relation to User who this exception is assigned to.",
    example: "e5f6a7b8-c9d0-1234-efgh-234567890124",
  })
  /*
   * Deleting the person leaves the exception, assigned to no one: it was
   * ON DELETE CASCADE, so deleting the account of someone who had left the
   * project deleted every exception still assigned to them (#12212).
   */
  @ManyToOne(
    () => {
      return User;
    },
    {
      cascade: false,
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "assignToUserId" })
  public assignToUser?: User = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateTelemetryException,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditTelemetryException,
    ],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Assign to User ID",
    description: "User ID who this exception is assigned to.",
    example: "e5f6a7b8-c9d0-1234-efgh-234567890124",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public assignToUserId?: ObjectID = undefined;

  // assign to team.

  // assign to.
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateTelemetryException,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditTelemetryException,
    ],
  })
  @TableColumn({
    manyToOneRelationColumn: "assignToTeamId",
    type: TableColumnType.Entity,
    modelType: Team,
    title: "Assign to Team",
    description: "Relation to Team who this exception is assigned to.",
    example: "f6a7b8c9-d0e1-2345-fghi-345678901235",
  })
  @ManyToOne(
    () => {
      return Team;
    },
    {
      cascade: false,
      eager: false,
      nullable: true,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "assignToTeamId" })
  public assignToTeam?: Team = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateTelemetryException,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditTelemetryException,
    ],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Assign to Team ID",
    description: "Team ID who this exception is assigned to.",
    example: "f6a7b8c9-d0e1-2345-fghi-345678901235",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public assignToTeamId?: ObjectID = undefined;

  // mark as resolved by.

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateTelemetryException,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditTelemetryException,
    ],
  })
  @TableColumn({
    manyToOneRelationColumn: "markedAsResolvedByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Marked as Resolved By User",
    description:
      "Mark as resolved by User who marked this exception as resolved.",
    example: "a7b8c9d0-e1f2-3456-ghij-456789012346",
  })
  @ManyToOne(
    () => {
      return User;
    },
    {
      cascade: false,
      eager: false,
      nullable: true,
      createForeignKeyConstraints: false,
    },
  )
  @JoinColumn({ name: "markedAsResolvedByUserId" })
  public markedAsResolvedByUser?: User = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateTelemetryException,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditTelemetryException,
    ],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Marked as Resolved By User ID",
    description: "User ID who marked this exception as resolved.",
    example: "a7b8c9d0-e1f2-3456-ghij-456789012346",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public markedAsResolvedByUserId?: ObjectID = undefined;

  // Mark as archived by.

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateTelemetryException,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditTelemetryException,
    ],
  })
  @TableColumn({
    manyToOneRelationColumn: "markedAsArchivedByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Mark as Archived By User",
    description: "Mark as archived by User",
    example: "b8c9d0e1-f2a3-4567-hijk-567890123457",
  })
  @ManyToOne(
    () => {
      return User;
    },
    {
      cascade: false,
      eager: false,
      nullable: true,
      createForeignKeyConstraints: false,
    },
  )
  @JoinColumn({ name: "markedAsArchivedByUserId" })
  public markedAsArchivedByUser?: User = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateTelemetryException,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditTelemetryException,
    ],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Mark as Archived By User ID",
    description: "User ID who marked this exception as archived.",
    example: "b8c9d0e1-f2a3-4567-hijk-567890123457",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public markedAsArchivedByUserId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateTelemetryException,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditTelemetryException,
    ],
  })
  @TableColumn({
    title: "Is Resolved",
    description: "Is this exception resolved?",
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.Boolean,
    defaultValue: false,
    example: false,
    serverOwned: ServerOwned.Shared,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    unique: false,
    default: false,
  })
  public isResolved?: boolean = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateTelemetryException,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditTelemetryException,
    ],
  })
  @TableColumn({
    title: "Is Archived",
    description: "Is this exception archived?",
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.Boolean,
    defaultValue: false,
    example: false,
    serverOwned: ServerOwned.Shared,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    unique: false,
    default: false,
  })
  public isArchived?: boolean = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateTelemetryException,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditTelemetryException,
    ],
  })
  /*
   * Intentionally NOT indexed. occuranceCount is incremented on every
   * exception event by the ingest `ON CONFLICT … DO UPDATE` upsert. Indexing
   * a column that changes on every update disqualifies Postgres HOT updates
   * (n_tup_hot_upd stayed 0 across millions of updates), so each increment
   * rewrites every index entry while holding the row lock — under concurrent
   * workers hammering the same hot fingerprints this becomes a lock convoy
   * and statement-timeout (57014) failures that back the telemetry queue up.
   * The exceptions dashboard sorts by occuranceCount only after filtering on
   * (projectId, isResolved, isArchived) — served by that composite index —
   * so the small filtered set sorts cheaply without a dedicated index here.
   * See migration 1782500000000-OptimizeTelemetryExceptionWritePath.
   */
  @TableColumn({
    title: "Occurances",
    description: "Number of times this exception has occurred",
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.Number,
    defaultValue: 1,
    example: 42,
    serverOwned: ServerOwned.AfterCreate,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    unique: false,
    default: 1,
  })
  public occuranceCount?: number = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateTelemetryException,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditTelemetryException,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
    title: "First Seen In Release",
    description:
      "The service version / release in which this exception was first observed",
    example: "v1.2.3",
    serverOwned: ServerOwned.AfterCreate,
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public firstSeenInRelease?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateTelemetryException,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditTelemetryException,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
    title: "Last Seen In Release",
    description:
      "The most recent service version / release in which this exception was observed",
    example: "v1.4.0",
    serverOwned: ServerOwned.AfterCreate,
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public lastSeenInRelease?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateTelemetryException,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditTelemetryException,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
    title: "Environment",
    description:
      "Deployment environment from deployment.environment resource attribute",
    example: "production",
    serverOwned: ServerOwned.AfterCreate,
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public environment?: string = undefined;

  @ColumnAccessControl({
    /*
     * Server-written only (isRoot bypasses column ACL): this is derived
     * state maintained by ingest / triage / the PR-state sync — a client
     * PATCH must not be able to set it (the value flows into LLM prompts
     * and public PR text, and it gates the automatic fix lane).
     */
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [],
  })
  /*
   * Sticky rollup of the OTel exception.escaped flag: true once ANY
   * occurrence of this group escaped its span scope (was unhandled).
   * Maintained by the ingest upsert with `unhandled OR EXCLUDED.unhandled`
   * — a group never flips back to handled. Handled exceptions are usually
   * expected/operational errors, which is a key signal for deciding
   * whether an AI fix PR is warranted.
   */
  @TableColumn({
    title: "Unhandled",
    description:
      "True when at least one occurrence of this exception escaped its span scope (was unhandled, per OTel exception.escaped)",
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.Boolean,
    defaultValue: false,
    example: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    unique: false,
    default: false,
  })
  public unhandled?: boolean = undefined;

  @ColumnAccessControl({
    /*
     * Server-written only (isRoot bypasses column ACL): this is derived
     * state maintained by ingest / triage / the PR-state sync — a client
     * PATCH must not be able to set it (the value flows into LLM prompts
     * and public PR text, and it gates the automatic fix lane).
     */
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [],
  })
  /*
   * Verdict of the AI insight triage for this exception group: is this a
   * code defect the AI should try to fix, an expected end-user error, an
   * expected denial (auth/paywall/probe), or an infrastructure condition?
   * Values come from ExceptionAIClassification. Written by the triage
   * runner; the automatic fix lane only opens PRs for CodeFault groups.
   */
  @TableColumn({
    title: "AI Classification",
    description:
      "AI triage verdict for this exception group (code-fault, user-error, expected-denial, infrastructure)",
    required: false,
    type: TableColumnType.ShortText,
    example: "code-fault",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public aiClassification?: string = undefined;

  @ColumnAccessControl({
    /*
     * Server-written only (isRoot bypasses column ACL): this is derived state
     * maintained by ingest / triage — a client PATCH must not be able to set
     * it, because this is the column the Issues list filters on and a
     * writable one would let a caller move its own exceptions out of the
     * actionable view.
     */
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [],
  })
  /*
   * The fault domain of this exception group — whose problem is it? Values
   * come from ErrorClass, the single platform-wide vocabulary (the emit path
   * stamps the same strings on the `error.class` span-event attribute, and
   * aiClassification is the same enum under its older name).
   *
   * NOT NULL with a DEFAULT is load-bearing here, not tidiness. The Issues
   * list scopes with `IncludesNone(NON_ACTIONABLE_ERROR_CLASSES)`, which
   * compiles to SQL `"errorClass" NOT IN ('user-error', 'expected-denial')`.
   * In SQL `NULL NOT IN (...)` evaluates to NULL — falsy, not true — so a
   * NULLABLE column would make every unclassified row fail that predicate and
   * silently disappear from the "show me the real failures" view: the exact
   * inverse of the fail-safe this whole scheme is built on. With NOT NULL
   * DEFAULT 'unknown', an unclassified row carries a value that is not in the
   * suppressed set, so it is an Issue by construction. (QueryHelper.notInOrNull
   * exists for exactly this trap; making the column NOT NULL means the Issues
   * scope never has to reach for it.)
   *
   * Deliberately typed `string` rather than `ErrorClass` (same as
   * aiClassification): rows written by an older release, or by a triage
   * runner echoing an LLM, can hold a value outside the enum. Readers run it
   * through toErrorClass(); an unrecognised value still fails the NOT IN
   * check, which keeps it visible.
   */
  @TableColumn({
    title: "Error Class",
    description:
      "Fault domain of this exception group (code-fault, user-error, expected-denial, infrastructure, unknown). Non-actionable classes are excluded from the Issues list.",
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.ShortText,
    defaultValue: ErrorClass.Unknown,
    example: "code-fault",
  })
  @Column({
    type: ColumnType.ShortText,
    nullable: false,
    length: ColumnLength.ShortText,
    default: ErrorClass.Unknown,
  })
  public errorClass?: string = undefined;

  @ColumnAccessControl({
    /*
     * Server-written only (isRoot bypasses column ACL): this is derived state
     * maintained by ingest / triage — a client PATCH must not be able to set
     * it, because a forged 'declared' would pin errorClass against every
     * later, better-informed writer.
     */
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [],
  })
  /*
   * Where the errorClass above came from, so a weaker source can never
   * silently overwrite a stronger one. Precedence is declared > manual (a
   * human) > ai > default, mirroring ErrorClass's "several possible sources"
   * note:
   *
   * - 'default'  — nobody classified it; errorClass is still 'unknown'.
   * - 'declared' — the emitting code said so at the throw / log site and the
   *                ingest carried it through on the span event.
   * - 'ai'       — the insight triage runner's verdict.
   * - 'manual'   — a human reclassified the group.
   *
   * Same NOT NULL DEFAULT reasoning as errorClass: a NULL source is
   * indistinguishable from 'default' for every writer that has to compare
   * precedence, and `NULL <> 'declared'` is NULL rather than true, so a
   * nullable column would make those guards silently skip every legacy row.
   */
  @TableColumn({
    title: "Error Class Source",
    description:
      "Where the error class came from: default (unclassified), declared (by the emitting code), ai (triage verdict) or manual (a human)",
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.ShortText,
    defaultValue: "default",
    example: "declared",
  })
  @Column({
    type: ColumnType.ShortText,
    nullable: false,
    length: ColumnLength.ShortText,
    default: "default",
  })
  public errorClassSource?: string = undefined;

  @ColumnAccessControl({
    /*
     * Server-written only (isRoot bypasses column ACL): this is derived
     * state maintained by ingest / triage / the PR-state sync — a client
     * PATCH must not be able to set it (the value flows into LLM prompts
     * and public PR text, and it gates the automatic fix lane).
     */
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [],
  })
  /*
   * Stamped when a human closes an AI-authored fix PR for this exception
   * without merging it — the strongest "the AI fix was not wanted" signal.
   * The automatic fix lane skips groups carrying this stamp; a human
   * clicking "Fix with AI" on the exception page clears it and retries.
   */
  @TableColumn({
    title: "AI Fix Declined At",
    description:
      "Set when an AI-authored fix pull request for this exception was closed without merging; suppresses further automatic fix attempts",
    required: false,
    type: TableColumnType.Date,
    example: "2026-01-01T00:00:00.000Z",
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public aiFixDeclinedAt?: Date = undefined;

  @ColumnAccessControl({
    /*
     * Ingest stamps it (its upsert writes as OneUptime). Editors may clear
     * it: resolving or reopening an exception does, in
     * TelemetryExceptionService.onBeforeUpdate, so the write that turns the
     * switch has to be allowed to carry it.
     */
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditTelemetryException,
    ],
  })
  /*
   * When this exception last came back after it was resolved: the ingest
   * upsert reopens a resolved exception on an occurrence that happened after
   * it was resolved (and, when it was resolved in the next release, came from
   * another release) and stamps the time here. The exception reads as
   * Regressed while it stays unresolved. Resolving or reopening it by hand
   * clears it, so a manual reopen never reads as a regression.
   */
  @TableColumn({
    title: "Regressed At",
    description:
      "When this exception last came back after it was resolved. Empty when it has not come back since someone last resolved or reopened it.",
    required: false,
    type: TableColumnType.Date,
    example: "2026-01-01T00:00:00.000Z",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public regressedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditTelemetryException,
    ],
  })
  /*
   * "Resolve in next release": the release that was current when the
   * exception was resolved, while the fix ships in the one after it.
   * Occurrences from this release - pods still running it during a rollout -
   * do not reopen the exception; one from any other release does. Empty for
   * a plain resolve, where any later occurrence reopens it. Cleared whenever
   * the exception is reopened.
   */
  @TableColumn({
    title: "Resolved in Release After",
    description:
      "Set when the exception was resolved in the next release: the release it was resolved after. Occurrences from this release do not reopen the exception; an occurrence from any other release does.",
    required: false,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
    example: "v1.4.0",
    serverOwned: ServerOwned.Shared,
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public resolvedInReleaseAfter?: string = undefined;

  @ColumnAccessControl({
    /*
     * Server-written only (isRoot bypasses column ACL): OneUptime AI's
     * answer, written by ExceptionExplainer and nobody else, so a client
     * PATCH cannot put words in its mouth.
     */
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [],
  })
  /*
   * OneUptime AI's explanation of this exception: what happened, the likely
   * root cause and the suggested fix (ExceptionAIExplanation), written from
   * its stack trace, the trace and logs of its latest occurrence and the
   * deploys around it. Kept so the next reader does not pay for it again;
   * anyone who may read the exception can ask for a new one.
   */
  @TableColumn({
    title: "AI Explanation",
    description:
      "OneUptime AI's explanation of this exception: a summary, the likely root cause, a suggested fix, how confident it is, the suspect stack frames and next steps.",
    required: false,
    type: TableColumnType.JSON,
  })
  @Column({
    nullable: true,
    type: ColumnType.JSON,
  })
  public aiExplanation?: ExceptionAIExplanation = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [],
  })
  @TableColumn({
    title: "AI Explanation Generated At",
    description:
      "When OneUptime AI last wrote its explanation of this exception.",
    required: false,
    type: TableColumnType.Date,
    example: "2026-01-01T00:00:00.000Z",
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public aiExplanationGeneratedAt?: Date = undefined;

  /*
   * MERGED INTO ANOTHER EXCEPTION.
   *
   * Set on an exception someone merged into another as the same bug
   * (TelemetryExceptionMerge): its fingerprint is then an alias of that one.
   * Ingest counts each new occurrence of it on the exception it was merged
   * into as well, the lists and counts leave it out (TelemetryExceptionService
   * hides merged rows from every read that does not name them), and the
   * exception it was merged into shows its occurrences. It keeps its own
   * count and state, so unmerging gives it back as it would have been. Never
   * written through the API: merging and unmerging move the counts with it,
   * so only TelemetryExceptionMerge writes it.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "mergedIntoTelemetryExceptionId",
    type: TableColumnType.Entity,
    modelType: TelemetryException,
    title: "Merged Into Exception",
    description:
      "The exception this one was merged into as the same bug. Its occurrences count there.",
  })
  @ManyToOne(
    () => {
      return TelemetryException;
    },
    {
      eager: false,
      nullable: true,
      // Deleting the exception it was merged into brings this one back.
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "mergedIntoTelemetryExceptionId" })
  public mergedIntoTelemetryException?: TelemetryException = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Merged Into Exception ID",
    description:
      "ID of the exception this one was merged into as the same bug. Empty for an exception that was not merged.",
    example: "a1b2c3d4-e5f6-7890-abcd-ef1234567890",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public mergedIntoTelemetryExceptionId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [],
  })
  @TableColumn({
    title: "Merged At",
    description: "When this exception was merged into another.",
    required: false,
    type: TableColumnType.Date,
    example: "2026-01-01T00:00:00.000Z",
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public mergedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "mergedByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Merged By User",
    description: "Relation to the user who merged this exception into another.",
  })
  @ManyToOne(
    () => {
      return User;
    },
    {
      eager: false,
      nullable: true,
      createForeignKeyConstraints: false,
    },
  )
  @JoinColumn({ name: "mergedByUserId" })
  public mergedByUser?: User = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    title: "Merged By User ID",
    description: "ID of the user who merged this exception into another.",
    example: "a1b2c3d4-e5f6-7890-abcd-ef1234567890",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public mergedByUserId?: ObjectID = undefined;

  /*
   * AN EXCEPTION'S FORMER FINGERPRINT (#10619).
   *
   * Set on a row that is no exception of its own, only the fingerprint an
   * exception had before OneUptime moved it to a private one: a scrub rule
   * hid part of the text its old fingerprint was an unkeyed hash of, so
   * whoever read that fingerprint could hash guesses at the hidden value
   * (TelemetryExceptionRekey). The row keeps the old fingerprint as a merged
   * alias of the exception's group - merged into the exception, or into the
   * one it was merged into - so the occurrences recorded under it before
   * the move, which keep it in ClickHouse, are still that exception's. It
   * is never listed, merged or unmerged on its own, and goes with its
   * exception when that one is deleted. Only OneUptime writes it.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "formerFingerprintOfTelemetryExceptionId",
    type: TableColumnType.Entity,
    modelType: TelemetryException,
    title: "Former Fingerprint Of Exception",
    description:
      "The exception whose former fingerprint this row keeps. OneUptime moved that exception to a private fingerprint because a scrub rule hid part of what its old one was made from; its occurrences recorded before the move keep the old one and count there.",
  })
  @ManyToOne(
    () => {
      return TelemetryException;
    },
    {
      eager: false,
      nullable: true,
      // The former fingerprint goes with its exception.
      onDelete: "CASCADE",
      orphanedRowAction: "delete",
    },
  )
  @JoinColumn({ name: "formerFingerprintOfTelemetryExceptionId" })
  public formerFingerprintOfTelemetryException?: TelemetryException = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Former Fingerprint Of Exception ID",
    description:
      "ID of the exception whose former fingerprint this row keeps. Empty for an exception of its own.",
    example: "a1b2c3d4-e5f6-7890-abcd-ef1234567890",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public formerFingerprintOfTelemetryExceptionId?: ObjectID = undefined;

  /*
   * THE EXCEPTION A SCRUB RULE SPLIT THIS ONE FROM (#10618).
   *
   * Before #10434 the logs ingest grouped an exception found in a log by
   * the text the scrub rules left, so a rule that hid part of it split it:
   * the rule's occurrences made this exception, while the one they were
   * counted in before kept the rest. Ingest records the pair once it sees
   * it - an occurrence that lands here under the text the rules left while
   * an exception exists under what it said as it arrived - and the page
   * offers to merge the two, the older one kept. Nothing is merged without
   * a person. Only OneUptime writes it.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "splitFromTelemetryExceptionId",
    type: TableColumnType.Entity,
    modelType: TelemetryException,
    title: "Split From Exception",
    description:
      "The exception a scrub rule split this one from, in a version of OneUptime before scrub rules stopped splitting exceptions. Its occurrences were counted there before the rule.",
  })
  @ManyToOne(
    () => {
      return TelemetryException;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "splitFromTelemetryExceptionId" })
  public splitFromTelemetryException?: TelemetryException = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      Permission.ReadTelemetryException,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Split From Exception ID",
    description:
      "ID of the exception a scrub rule split this one from. Empty for an exception no rule split.",
    example: "a1b2c3d4-e5f6-7890-abcd-ef1234567890",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public splitFromTelemetryExceptionId?: ObjectID = undefined;
}
