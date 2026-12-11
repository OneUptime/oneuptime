import Incident from "./Incident";
import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import ColumnType from "../../Types/Database/ColumnType";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import Dictionary from "../../Types/Dictionary";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import { Column, Entity, Index, JoinColumn, ManyToOne } from "typeorm";

/*
 * THE LIVE DOCUMENT AN INCIDENT'S POSTMORTEM IS WRITTEN IN, TOGETHER (#12071).
 *
 * Several people edit a postmortem at once in the browser, each editor a
 * Yjs CRDT kept in step through the Dashboard's realtime connection
 * (Server/Utils/Realtime/PostmortemCollaboration). This is that shared
 * document's state, one row per incident: every edit anyone made, merged,
 * so a page that opens the postmortem - or one that comes back after being
 * offline - gets exactly what it is missing.
 *
 * An edit is not merged into the state as it is made: it is added to the
 * document's edit log (IncidentPostmortemDocumentEdit, #12174), and the log
 * is folded into the state when the edits are written back, or once it
 * holds many. The state with its log is the document.
 *
 * The postmortem itself is still the incident's Markdown
 * (Incident.postmortemNote), which the status page, notifications, OneUptime
 * AI and the API read: the document is written back to it once the edits
 * settle (writtenMarkdown says what it was last written as), and a note
 * written anywhere else - the API, a template, OneUptime AI - is merged into
 * the document. A row is made the first time someone opens the postmortem;
 * an incident nobody opened has none, and its note is all there is.
 *
 * Written and read only by OneUptime (IncidentPostmortemDocumentService):
 * no client reads or writes a row, it has no API, and it goes with its
 * incident.
 */
@TenantColumn("projectId")
@TableAccessControl({
  create: [],
  read: [],
  delete: [],
  update: [],
})
@Entity({
  name: "IncidentPostmortemDocument",
})
@TableMetadata({
  tableName: "IncidentPostmortemDocument",
  singularName: "Postmortem Document",
  pluralName: "Postmortem Documents",
  icon: IconProp.DocumentText,
  tableDescription:
    "Internal record of the live document an incident's postmortem is written in together: every edit, merged, and what it was last written to the incident as.",
})
// One document per incident.
@Index(["incidentId"], { unique: true })
/*
 * The documents with edits still to write back to their incident, or an
 * editing session still to close, for the Workers' sweep: the few being
 * edited at any moment, so the index holds only them.
 */
@Index(["lastEditedAt"], {
  where: `"isWriteBackPending" = true OR "editingStartedAt" IS NOT NULL`,
})
export default class IncidentPostmortemDocument extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "The project of the incident whose postmortem this is.",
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
    read: [],
    update: [],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of the project of the incident whose postmortem this is.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "incidentId",
    type: TableColumnType.Entity,
    modelType: Incident,
    title: "Incident",
    description: "The incident whose postmortem this document is.",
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

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Incident ID",
    description: "ID of the incident whose postmortem this document is.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public incidentId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    required: true,
    title: "State",
    description:
      "The shared document's Yjs state, as base64: every edit anyone made, merged into one update, but for the edits still in the document's edit log.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: false,
  })
  public state?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Markdown,
    required: false,
    title: "Written Markdown",
    description:
      "The Markdown the document was last written to its incident as, or read from it as: a postmortem note that differs was written somewhere else, and is merged into the document.",
  })
  @Column({
    type: ColumnType.Markdown,
    nullable: true,
  })
  public writtenMarkdown?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    required: true,
    isDefaultValueColumn: true,
    defaultValue: false,
    title: "Is Write Back Pending",
    description:
      "Whether the document has edits not written back to its incident's postmortem note yet.",
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public isWriteBackPending?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    title: "Last Edited At",
    description: "When someone last edited the document.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public lastEditedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "lastEditedByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Last Edited By User",
    description: "The person who last edited the document.",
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
  @JoinColumn({ name: "lastEditedByUserId" })
  public lastEditedByUser?: User = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    title: "Last Edited By User ID",
    description: "ID of the person who last edited the document.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public lastEditedByUserId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    title: "Editing Started At",
    description:
      "When the editing session still open began: the first edit since the incident's feed last said the postmortem was updated. Empty while nobody is editing.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public editingStartedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Markdown,
    required: false,
    title: "Editing Started Markdown",
    description:
      "The postmortem's Markdown as the editing session still open began: a session that ends reading the same changed nothing. Empty while nobody is editing.",
  })
  @Column({
    type: ColumnType.Markdown,
    nullable: true,
  })
  public editingStartedMarkdown?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    title: "Editing User IDs",
    description:
      "IDs of the people who edited the document in the editing session still open.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public editingUserIds?: Array<string> = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    title: "Mentioned User IDs",
    description:
      "IDs of the people the document mentions who were told, or were mentioned before it was first opened: each is told once.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public mentionedUserIds?: Array<string> = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    title: "Mentioned By User IDs",
    description:
      "Who mentioned each person the editing session still open mentions: by the mentioned person's ID, the ID of the person whose edit first put a mention of them in. Empty while nobody is editing.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public mentionedByUserIds?: Dictionary<string> = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    required: true,
    isDefaultValueColumn: true,
    defaultValue: 0,
    title: "Pending Edit Count",
    description:
      "How many edits wait in the document's edit log, not folded into its state yet.",
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    default: 0,
  })
  public pendingEditCount?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    required: true,
    isDefaultValueColumn: true,
    defaultValue: 0,
    title: "Pending Edit Bytes",
    description:
      "How many bytes the edits waiting in the document's edit log take: with its state, what the document's size is held to.",
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    default: 0,
  })
  public pendingEditBytes?: number = undefined;
}
