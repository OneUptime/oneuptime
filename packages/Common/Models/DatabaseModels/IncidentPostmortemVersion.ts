import Incident from "./Incident";
import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import OwnedThrough from "../../Types/Database/AccessControl/OwnedThrough";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import CanAccessIfCanReadOn from "../../Types/Database/CanAccessIfCanReadOn";
import ColumnLength from "../../Types/Database/ColumnLength";
import ColumnType from "../../Types/Database/ColumnType";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import EnableMCP from "../../Types/Database/EnableMCP";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import PostmortemVersionKind from "../../Types/Incident/PostmortemVersionKind";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import { Column, Entity, Index, JoinColumn, ManyToOne } from "typeorm";

/*
 * AN EARLIER VERSION OF AN INCIDENT'S POSTMORTEM (#12076).
 *
 * Several people write a postmortem at once, and OneUptime AI or a template
 * can replace what is written: every change must be possible to look at
 * again and undo. A version is the postmortem's Markdown as it read at a
 * moment, with who had been writing it:
 *
 *   - after each editing session that changed it (PostmortemVersionKind
 *     .EditingSession), written by OneUptime as the session closes;
 *   - before a template, a draft by OneUptime AI or a restore replaces what
 *     is written (BeforeReplace), so the replaced words can come back;
 *   - when someone saves one, with a name ("Sent to the customer").
 *
 * Read like the incident (OwnedThrough: a private incident's versions are
 * its team's). Saving a named version is a person's; every other version is
 * OneUptime's to write, and a version never changes once written.
 */
const readPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.Viewer,
  Permission.IncidentAdmin,
  Permission.IncidentMember,
  Permission.IncidentViewer,
  Permission.ReadIncidentPostmortemVersion,
];

const createPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.IncidentAdmin,
  Permission.IncidentMember,
  Permission.CreateIncidentPostmortemVersion,
];

const createOnlyColumnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: createPermissions,
  read: readPermissions,
  update: [],
};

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
@CanAccessIfCanReadOn("incident")
@TenantColumn("projectId")
@TableAccessControl({
  create: createPermissions,
  read: readPermissions,
  // A version is kept: only the project's owners and admins delete one.
  delete: [Permission.ProjectOwner, Permission.ProjectAdmin],
  update: [],
})
@CrudApiEndpoint(new Route("/incident-postmortem-version"))
@OwnedThrough("incidentId", Incident)
@Entity({
  name: "IncidentPostmortemVersion",
})
@TableMetadata({
  tableName: "IncidentPostmortemVersion",
  singularName: "Postmortem Version",
  pluralName: "Postmortem Versions",
  icon: IconProp.Clock,
  tableDescription:
    "An earlier version of an incident's postmortem: what it said, when, and who had been writing it.",
  // A version saved by a colleague, or by an editing session, shows at once.
  enableRealtimeEventsOn: {
    create: true,
    delete: true,
  },
})
// An incident's versions, newest first.
@Index(["incidentId", "createdAt"])
export default class IncidentPostmortemVersion extends BaseModel {
  @ColumnAccessControl(createOnlyColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to the project this version belongs to.",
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
    description: "ID of the project this version belongs to.",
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
    description: "The incident whose postmortem this is a version of.",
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
    description: "ID of the incident whose postmortem this is a version of.",
    example: "a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public incidentId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    required: false,
    type: TableColumnType.Markdown,
    computed: true,
    title: "Markdown",
    description:
      "What the postmortem said, in Markdown: read by OneUptime from the postmortem as the version is kept, edits not written back yet included.",
    example: "## Summary\n\nThe primary Postgres node ran out of disk space.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Markdown,
  })
  public markdown?: string = undefined;

  @ColumnAccessControl(createOnlyColumnAccess)
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Name",
    description:
      "A name someone gave the version as they saved it. Empty for a version OneUptime kept.",
    example: "Sent to the customer",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public name?: string = undefined;

  @ColumnAccessControl(createOnlyColumnAccess)
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(PostmortemVersionKind),
    title: "Kind",
    description:
      "Why the version was kept: Saved, by someone, with a name; BeforeReplace, before a template, a draft or a restore replaced it; EditingSession, by OneUptime, after people edited it.",
    defaultValue: PostmortemVersionKind.Saved,
    example: PostmortemVersionKind.EditingSession,
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    default: PostmortemVersionKind.Saved,
  })
  public kind?: PostmortemVersionKind = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    computed: true,
    title: "Editor User IDs",
    description:
      "IDs of the people who had been writing the postmortem when the version was kept.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public editorUserIds?: Array<string> = undefined;

  @ColumnAccessControl(createOnlyColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Created By User",
    description:
      "The person who saved the version, or who last edited the postmortem before OneUptime kept it.",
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
    description:
      "ID of the person who saved the version, or who last edited the postmortem before OneUptime kept it.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public createdByUserId?: ObjectID = undefined;
}
