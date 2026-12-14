import Project from "./Project";
import Service from "./Service";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";

/*
 * WHAT A SOURCE MAP HOLDS, KEPT ONCE FOR ITS SERVICE (#12293).
 *
 * A web build uploads its maps on every deploy, and most of them are the
 * same bytes as the release before: a chunk whose code did not change keeps
 * its name and its map. Each upload used to keep its own copy of the map
 * JSON on its TelemetrySourceMap row. Now the row names its map by the
 * SHA-256 of its JSON (TelemetrySourceMap.contentHash), and the JSON is
 * kept here, once for each service, however many releases upload it.
 *
 * It is kept compressed (Brotli, Utils/Telemetry/SourceMapStorage): on real
 * maps, 13 to 29% of their JSON, where Postgres's own compression of the
 * text kept 20 to 42%.
 *
 * A row goes when no source map names it any more: once the last of them is
 * deleted (TelemetrySourceMapService's delete hooks), with its service or
 * its project (their relations cascade), or, should a delete's hook not get
 * to it, SOURCE_MAP_RETENTION_DAYS and a day after a map last named it
 * (TelemetrySourceMapContentService says why that is safe).
 *
 * Server only: written and read by TelemetrySourceMapService and nothing
 * else. Nobody reads or writes it through the API; a map's content is read
 * through the map, with the map's permissions.
 */
@TenantColumn("projectId")
@TableAccessControl({
  create: [],
  read: [],
  delete: [],
  update: [],
})
@TableMetadata({
  tableName: "TelemetrySourceMapContent",
  singularName: "Source Map Content",
  pluralName: "Source Map Contents",
  icon: IconProp.Code,
  tableDescription:
    "Internal: the JSON of uploaded source maps, compressed and kept once per service for every release that uploads the same map.",
})
// One row per map JSON in a service: how a map's content is found, and kept once.
export default class TelemetrySourceMapContent extends BaseModel {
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
    description: "Relation to Project Resource in which this object belongs",
  })
  public project?: Project = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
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
    read: [],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "serviceId",
    type: TableColumnType.Entity,
    modelType: Service,
    title: "Service",
    description: "The telemetry service whose source maps hold this JSON",
  })
  public service?: Service = undefined;

  /*
   * Its own index, for the service's delete: the database deletes the rows
   * of a deleted service by it (the unique index above leads with the
   * project).
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Service ID",
    description: "ID of the telemetry service whose source maps hold this JSON",
  })
  public serviceId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    title: "Content Hash",
    description:
      "SHA-256 of the source map JSON, in hex: what the source maps holding it name it by",
  })
  public contentHash?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Number,
    title: "Size in Bytes",
    description: "Size of the source map JSON in bytes, before compression",
  })
  public sizeInBytes?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.File,
    title: "Compressed Content",
    description: "The source map JSON, compressed with Brotli",
  })
  public compressedContent?: Buffer = undefined;
}
