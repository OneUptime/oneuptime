import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import ColumnLength from "../../Types/Database/ColumnLength";
import ColumnType from "../../Types/Database/ColumnType";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import IconProp from "../../Types/Icon/IconProp";
import { JSONArray } from "../../Types/JSON";
import { Column, Entity, Index } from "typeorm";

/*
 * A sync of ClickHouse's schema with the models (#12891): what the migrate
 * Job, or OneUptime as it starts, found it could not do - a column whose
 * type differs from the model, a materialized view it left out or could not
 * create - and whether it got through (Server/Utils/Database/
 * ClickhouseSchemaSyncLog). The latest row stands for the schema as it is:
 * the Migrations page lists what it found, and OneUptime Health warns. The
 * values are Types/Database/ClickhouseSchemaSync's.
 *
 * Access control is empty (root-only): rows are written by the sync and
 * read by the master-admin health endpoint with raw queries, never by
 * tenant users, so no CRUD API is exposed.
 */
@TableAccessControl({
  create: [],
  read: [],
  delete: [],
  update: [],
})
@TableMetadata({
  tableName: "ClickhouseSchemaSync",
  singularName: "ClickHouse Schema Sync",
  pluralName: "ClickHouse Schema Syncs",
  icon: IconProp.Database,
  tableDescription:
    "Syncs of ClickHouse's schema with the models: what each could not do, and whether it got through.",
})
@Entity({
  name: "ClickhouseSchemaSync",
})
export default class ClickhouseSchemaSync extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    title: "App Version",
    description: "The release whose models the schema was compared with.",
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public appVersion?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Host Name",
    description: "Hostname / pod that ran the sync.",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public hostName?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    title: "Status",
    description:
      "'Done' (through every table and view) or 'Failed' (stopped by an error).",
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public status?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    title: "Error Message",
    description: "Why a sync that failed stopped (credentials redacted).",
  })
  @Column({
    nullable: true,
    type: ColumnType.VeryLongText,
  })
  public errorMessage?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Issues",
    description:
      "What the sync could not do: each with its kind, table, column or view, the model's and the table's type, and why.",
  })
  @Column({
    nullable: true,
    type: ColumnType.JSON,
  })
  public issues?: JSONArray = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @Index()
  @TableColumn({
    required: true,
    type: TableColumnType.Date,
    title: "Synced At",
    description: "When the sync finished, by the database's clock.",
  })
  @Column({
    nullable: false,
    type: ColumnType.Date,
  })
  public syncedAt?: Date = undefined;
}
