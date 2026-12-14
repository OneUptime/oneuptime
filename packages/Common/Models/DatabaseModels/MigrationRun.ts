import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import IconProp from "../../Types/Icon/IconProp";

/*
 * A run of the migrations (#12883): what the migrate Job, or a process that
 * migrates as it starts, is applying, kept up to date while it runs
 * (Server/Utils/Database/MigrationRunRecorder) - the release, the step and
 * the migration it is on, with a heartbeat every 15 seconds - and how it
 * ended.
 *
 * During a Kubernetes upgrade the old release's pods serve while the new
 * release's migrate Job runs, so OneUptime Health is answered by the old
 * release: it reads the latest run with one plain query (the values are
 * Types/Database/MigrationRun's) to say how far the new release's
 * migrations are, and when they failed or stopped reporting.
 *
 * Access control is empty (root-only): rows are written by the migration
 * runners and read by the master-admin health endpoint with raw queries,
 * never by tenant users, so no CRUD API is exposed.
 */
@TableAccessControl({
  create: [],
  read: [],
  delete: [],
  update: [],
})
@TableMetadata({
  tableName: "MigrationRun",
  singularName: "Migration Run",
  pluralName: "Migration Runs",
  icon: IconProp.Database,
  tableDescription:
    "Runs of the database migrations: the release, the step and the migration each is on, its heartbeat, and how it ended.",
})
export default class MigrationRun extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    title: "App Version",
    description: "The release whose migrations the run applies.",
  })
  public appVersion?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    title: "Runner",
    description:
      "What applies them: 'MigrateJob' (the Helm chart's migrate Job) or 'AppBoot' (a process that migrates as it starts).",
  })
  public runner?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Host Name",
    description: "Hostname / pod that runs them.",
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
    description: "'Running', 'Failed' or 'Done'.",
  })
  public status?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Phase",
    description:
      "The step it is on: 'PostgresSchema', 'ClickhouseSchema', 'DataMigration' or 'StartupMigration'.",
  })
  public phase?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "Migration Name",
    description:
      "The migration it is on, or failed at; empty between two, and once it is done.",
  })
  public migrationName?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Migration Index",
    description:
      "The place of that migration among the ones the step applies, from 1.",
  })
  public migrationIndex?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Migration Total",
    description: "How many migrations the step applies.",
  })
  public migrationTotal?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    title: "Error Message",
    description: "Why it failed (credentials redacted).",
  })
  public errorMessage?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Date,
    title: "Started At",
    description: "When the run started.",
  })
  public startedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Date,
    title: "Heartbeat At",
    description: "When the run last said it goes on.",
  })
  public heartbeatAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Migration Started At",
    description: "When the migration it is on started.",
  })
  public migrationStartedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Finished At",
    description: "When the run failed or was done.",
  })
  public finishedAt?: Date = undefined;
}
