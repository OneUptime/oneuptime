import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import ColumnLength from "../../Types/Database/ColumnLength";
import ColumnType from "../../Types/Database/ColumnType";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import IconProp from "../../Types/Icon/IconProp";
import { Column, Entity, Index } from "typeorm";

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
@Entity({
  name: "MigrationRun",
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
    required: true,
    type: TableColumnType.ShortText,
    title: "Runner",
    description:
      "What applies them: 'MigrateJob' (the Helm chart's migrate Job) or 'AppBoot' (a process that migrates as it starts).",
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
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
    description: "'Running', 'Failed' or 'Done'.",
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
    type: TableColumnType.ShortText,
    title: "Phase",
    description:
      "The step it is on: 'PostgresSchema', 'ClickhouseSchema', 'DataMigration' or 'StartupMigration'.",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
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
  @Column({
    nullable: true,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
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
  @Column({
    nullable: true,
    type: ColumnType.Number,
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
  @Column({
    nullable: true,
    type: ColumnType.Number,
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
  @Index()
  @TableColumn({
    required: true,
    type: TableColumnType.Date,
    title: "Started At",
    description: "When the run started.",
  })
  @Column({
    nullable: false,
    type: ColumnType.Date,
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
  @Column({
    nullable: false,
    type: ColumnType.Date,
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
  @Column({
    nullable: true,
    type: ColumnType.Date,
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
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public finishedAt?: Date = undefined;
}
