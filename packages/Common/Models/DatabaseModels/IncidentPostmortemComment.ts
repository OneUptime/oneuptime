import Incident from "./Incident";
import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import OwnedThrough from "../../Types/Database/AccessControl/OwnedThrough";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import CanAccessIfCanReadOn from "../../Types/Database/CanAccessIfCanReadOn";
import ColumnType from "../../Types/Database/ColumnType";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import EnableMCP from "../../Types/Database/EnableMCP";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import { Column, Entity, Index, JoinColumn, ManyToOne } from "typeorm";

/*
 * A COMMENT ON AN INCIDENT'S POSTMORTEM (#12073).
 *
 * People discuss a postmortem where it is written: on a sentence of it - the
 * words the comment was left on are highlighted in the postmortem, by a mark
 * in its shared document that names the comment (threadId) and moves with
 * the words as people edit around them, and is never published - or on the
 * postmortem as a whole. A comment starts a thread; replies name the comment
 * they answer (threadId), and the thread is resolved, or reopened, as one.
 *
 * Read like the incident: a postmortem's comments are part of it, so they
 * are read and written by whoever works on its incidents (the Incident
 * roles), and a private incident's are only its own team's (OwnedThrough,
 * PrivateRecordPermission). A comment is edited and deleted by the person who
 * wrote it alone (IncidentPostmortemCommentService); who resolved a thread,
 * and when, are OneUptime's to write, and so is whom its mentions told.
 */
const readPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.Viewer,
  Permission.IncidentAdmin,
  Permission.IncidentMember,
  Permission.IncidentViewer,
  Permission.ReadIncidentPostmortemComment,
];

const createPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.IncidentAdmin,
  Permission.IncidentMember,
  Permission.CreateIncidentPostmortemComment,
];

const updatePermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.IncidentAdmin,
  Permission.IncidentMember,
  Permission.EditIncidentPostmortemComment,
];

const deletePermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.IncidentAdmin,
  Permission.IncidentMember,
  Permission.DeleteIncidentPostmortemComment,
];

// Columns only OneUptime writes.
const serverWrittenColumnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: [],
  read: readPermissions,
  update: [],
};

// Columns a comment is created with and never changes.
const createOnlyColumnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: createPermissions,
  read: readPermissions,
  update: [],
};

@EnableDocumentation()
@EnableMCP()
@CanAccessIfCanReadOn("incident")
@TenantColumn("projectId")
@TableAccessControl({
  create: createPermissions,
  read: readPermissions,
  delete: deletePermissions,
  update: updatePermissions,
})
@CrudApiEndpoint(new Route("/incident-postmortem-comment"))
@OwnedThrough("incidentId", Incident)
@Entity({
  name: "IncidentPostmortemComment",
})
@TableMetadata({
  tableName: "IncidentPostmortemComment",
  singularName: "Postmortem Comment",
  pluralName: "Postmortem Comments",
  icon: IconProp.Chat,
  tableDescription:
    "A comment on an incident's postmortem, on words of it or on all of it, and the replies to it: a thread that is resolved as one.",
  // A reply or a resolve shows for everyone reading the postmortem at once.
  enableRealtimeEventsOn: {
    create: true,
    update: true,
    delete: true,
  },
})
// An incident's comments, in the order they were written.
@Index(["incidentId", "createdAt"])
// The comments whose mentions are still to be told, for the Workers.
@Index(["createdAt"], {
  where: `"isMentionNotificationPending" = true`,
})
export default class IncidentPostmortemComment extends BaseModel {
  @ColumnAccessControl(createOnlyColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to the project this comment belongs to.",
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
    description: "ID of the project this comment belongs to.",
    example: "5f8b9c0d-e1a2-4b3c-8d5e-6f7a8b9c0d1e",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl(createOnlyColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "incidentId",
    type: TableColumnType.Entity,
    modelType: Incident,
    title: "Incident",
    description: "The incident whose postmortem the comment is on.",
  })
  @ManyToOne(
    () => {
      return Incident;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "incidentId" })
  public incident?: Incident = undefined;

  @ColumnAccessControl(createOnlyColumnAccess)
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Incident ID",
    description: "ID of the incident whose postmortem the comment is on.",
    example: "a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public incidentId?: ObjectID = undefined;

  @ColumnAccessControl(createOnlyColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "threadId",
    type: TableColumnType.Entity,
    modelType: IncidentPostmortemComment,
    title: "Thread",
    description:
      "The comment this one replies to: the first comment of its thread. Empty for a comment that starts a thread.",
  })
  @ManyToOne(
    () => {
      return IncidentPostmortemComment;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "threadId" })
  public thread?: IncidentPostmortemComment = undefined;

  @ColumnAccessControl(createOnlyColumnAccess)
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Thread ID",
    description:
      "ID of the comment this one replies to. Empty for a comment that starts a thread.",
    example: "b2c3d4e5-f6a7-4b8c-9d0e-1f2a3b4c5d6e",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public threadId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Markdown,
    title: "Note",
    description:
      "What the comment says, in Markdown. A person mentioned in it is written as @ and their name.",
    example:
      "Is the pool size the root cause, or what made us hit it? @Alice Smith",
  })
  @Column({
    nullable: false,
    type: ColumnType.Markdown,
  })
  public note?: string = undefined;

  @ColumnAccessControl(createOnlyColumnAccess)
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    title: "Quoted Text",
    description:
      "The words of the postmortem the comment was left on, as they read then. Empty for a comment on the whole postmortem, and for a reply.",
    example: "The primary Postgres node ran out of disk space",
  })
  @Column({
    nullable: true,
    type: ColumnType.VeryLongText,
  })
  public quotedText?: string = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    title: "Mentioned User IDs",
    description:
      "IDs of the people the comment mentions, each told once. Only members of the project who can read the incident are kept.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public mentionedUserIds?: Array<string> = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.Boolean,
    canReadOnRelationQuery: true,
    title: "Is Resolved",
    description:
      "Whether the thread this comment starts is resolved. Resolving records who did and when; reopening clears both. Only a comment that starts a thread is resolved.",
    defaultValue: false,
    example: false,
  })
  @Column({
    nullable: false,
    type: ColumnType.Boolean,
    default: false,
  })
  public isResolved?: boolean = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    computed: true,
    title: "Resolved At",
    description: "When the thread was resolved. Empty while it is open.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public resolvedAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "resolvedByUserId",
    computed: true,
    type: TableColumnType.Entity,
    modelType: User,
    title: "Resolved By User",
    description: "The person who resolved the thread.",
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
  @JoinColumn({ name: "resolvedByUserId" })
  public resolvedByUser?: User = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    computed: true,
    title: "Resolved By User ID",
    description: "ID of the person who resolved the thread.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public resolvedByUserId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    computed: true,
    title: "Edited At",
    description:
      "When the person who wrote the comment last changed what it says. Empty when they never did.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public editedAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    computed: true,
    title: "Notified User IDs",
    description: "IDs of the people the comment's mentions have told.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public notifiedUserIds?: Array<string> = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Boolean,
    computed: true,
    isDefaultValueColumn: true,
    defaultValue: false,
    title: "Is Mention Notification Pending",
    description:
      "Whether people the comment mentions are still to be told. OneUptime tells them within a minute.",
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public isMentionNotificationPending?: boolean = undefined;

  @ColumnAccessControl(createOnlyColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Created By User",
    description: "The person who wrote the comment.",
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

  @ColumnAccessControl(createOnlyColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created By User ID",
    description: "ID of the person who wrote the comment.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public createdByUserId?: ObjectID = undefined;
}
