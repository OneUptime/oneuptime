import HostCollectorConfig from "./HostCollectorConfig";
import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";

/*
 * One saved version of a Collector Config: the config as it was, numbered
 * from 1, with who saved it and the SHA-256 a host reports once it runs it.
 *
 * Written only by HostCollectorConfigService, every time a config's YAML
 * changes - no caller may create, edit or delete one, so the list is the
 * config's history as it happened. An older version is put back by saving
 * its YAML to the config again, which adds a new version saying so.
 */
@EnableDocumentation()
@TenantColumn("projectId")
@TableAccessControl({
  create: [],
  read: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.ReadHostCollectorConfig,
  ],
  delete: [],
  update: [],
})
@CrudApiEndpoint(new Route("/host-collector-config-version"))
@TableMetadata({
  tableName: "HostCollectorConfigVersion",
  singularName: "Collector Config Version",
  pluralName: "Collector Config Versions",
  icon: IconProp.Clock,
  tableDescription:
    "Every saved version of a Collector Config, so each host can say which version it runs.",
})
export default class HostCollectorConfigVersion extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.ReadHostCollectorConfig,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to Project Resource in which this object belongs",
  })
  public project?: Project = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.ReadHostCollectorConfig,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of your OneUptime Project in which this object belongs",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.ReadHostCollectorConfig,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "hostCollectorConfigId",
    type: TableColumnType.Entity,
    modelType: HostCollectorConfig,
    title: "Collector Config",
    description: "The Collector Config this is a version of.",
  })
  public hostCollectorConfig?: HostCollectorConfig = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.ReadHostCollectorConfig,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Collector Config ID",
    description: "ID of the Collector Config this is a version of.",
  })
  public hostCollectorConfigId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.ReadHostCollectorConfig,
    ],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Number,
    canReadOnRelationQuery: true,
    title: "Version",
    description:
      "The version's number: 1 for the config as created, then one more for every saved change.",
  })
  public versionNumber?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.ReadHostCollectorConfig,
    ],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.VeryLongText,
    title: "Config",
    description: "The collector's config.yaml as this version saved it.",
  })
  public configYaml?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.ReadHostCollectorConfig,
    ],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    title: "Config Hash",
    description:
      "The SHA-256 of this version's config, which a host reports back once it runs it.",
  })
  public configHash?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.ReadHostCollectorConfig,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Change",
    description:
      "What this version did: created the config, changed it, or put an older version back.",
  })
  public changeNote?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.ReadHostCollectorConfig,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Saved by User",
    description: "The user who saved this version.",
  })
  public createdByUser?: User = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.ReadHostCollectorConfig,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Saved by User ID",
    description: "ID of the user who saved this version.",
  })
  public createdByUserId?: ObjectID = undefined;
}
