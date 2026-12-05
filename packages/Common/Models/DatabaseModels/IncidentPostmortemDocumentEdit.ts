import Incident from "./Incident";
import Project from "./Project";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import ColumnType from "../../Types/Database/ColumnType";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import { Column, Entity, Index, JoinColumn, ManyToOne } from "typeorm";

/*
 * THE EDIT LOG OF A POSTMORTEM WRITTEN TOGETHER (#12174).
 *
 * Each edit someone makes to a postmortem's live document (a Yjs update) is
 * one row here, added as it is made: what an edit costs is what it holds,
 * not the whole document, which IncidentPostmortemDocument keeps. The rows
 * of a document are folded into its state - merged in, then deleted - when
 * its edits are written back to the incident, or once they are many
 * (IncidentPostmortemDocumentService). The document is its state with
 * these merged in.
 *
 * Written and read only by OneUptime: no client reads or writes a row, it
 * has no API, and it goes with its incident.
 */
@TenantColumn("projectId")
@TableAccessControl({
  create: [],
  read: [],
  delete: [],
  update: [],
})
@Entity({
  name: "IncidentPostmortemDocumentEdit",
})
@TableMetadata({
  tableName: "IncidentPostmortemDocumentEdit",
  singularName: "Postmortem Document Edit",
  pluralName: "Postmortem Document Edits",
  icon: IconProp.DocumentText,
  tableDescription:
    "Internal record of an edit to the live document an incident's postmortem is written in together, kept until it is folded into the document.",
})
export default class IncidentPostmortemDocumentEdit extends BaseModel {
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
    description: "The project of the incident whose postmortem was edited.",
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
    description:
      "ID of the project of the incident whose postmortem was edited.",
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
    description: "The incident whose postmortem was edited.",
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

  // A document's edits are read and folded together.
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
    title: "Incident ID",
    description: "ID of the incident whose postmortem was edited.",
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
    type: TableColumnType.File,
    required: true,
    title: "Yjs Update",
    description: "The edit: a Yjs update of the postmortem's document.",
  })
  @Column({
    type: ColumnType.File,
    nullable: false,
  })
  public yjsUpdate?: Buffer = undefined;
}
