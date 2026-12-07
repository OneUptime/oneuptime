import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import ColumnLength from "../../Types/Database/ColumnLength";
import ColumnType from "../../Types/Database/ColumnType";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TimeOrderedIds from "../../Types/Database/TimeOrderedIds";
import IconProp from "../../Types/Icon/IconProp";
import { JSONObject } from "../../Types/JSON";
import { Column, Entity, Index } from "typeorm";

export enum InstanceHealthLogEventType {
  ClickHouseCapacityNotification = "ClickHouseCapacityNotification",
  ClickHouseDataPruning = "ClickHouseDataPruning",
  RedisMemoryNotification = "RedisMemoryNotification",
  RedisConnectionSaturationNotification = "RedisConnectionSaturationNotification",
  RedisKeyEvictionNotification = "RedisKeyEvictionNotification",
  RedisPersistenceFailureNotification = "RedisPersistenceFailureNotification",
  PostgresStorageNotification = "PostgresStorageNotification",
  PostgresConnectionSaturationNotification = "PostgresConnectionSaturationNotification",
  PostgresWraparoundNotification = "PostgresWraparoundNotification",
  PostgresReplicationSlotNotification = "PostgresReplicationSlotNotification",
  /*
   * What this server is about to run out of, on every edition
   * (Types/InstanceCapacity, Workers' EvaluateInstanceCapacity): always on,
   * nothing to configure. The column is a varchar, so a new kind needs no
   * migration.
   */
  ValkeyCapacityNotification = "ValkeyCapacityNotification",
  QueueBacklogNotification = "QueueBacklogNotification",
  PostgresConnectionCapacityNotification = "PostgresConnectionCapacityNotification",
  // PostgreSQL's volume (#12766).
  PostgresDiskCapacityNotification = "PostgresDiskCapacityNotification",
  ProbeBacklogNotification = "ProbeBacklogNotification",
  /*
   * Browsers refuse the certificate people get at HOST, or it expires
   * within two weeks (#12970, Workers' EvaluateServedCertificate).
   */
  ServedCertificateNotification = "ServedCertificateNotification",
  /*
   * What an upgrade (or a rollback) changed: the releases, how long it took,
   * the schema migrations it applied, and the findings that came and went.
   * Written once the new release has run for 15 minutes, its metadata the
   * report (#12894, Types/InstallationHealth/UpgradeReport, Workers'
   * RecordUpgradeReports).
   */
  Upgrade = "Upgrade",
  /*
   * A service's log level a master admin raised for a while in OneUptime
   * Health > Diagnostic Logs, ended early, or that ran out (#12835,
   * Server/Utils/RaisedLogLevelAudit).
   */
  LogLevelRaised = "LogLevelRaised",
  LogLevelRaiseEnded = "LogLevelRaiseEnded",
  LogLevelRaiseRanOut = "LogLevelRaiseRanOut",
  /*
   * A master admin turned Monitor This OneUptime on or off in Admin
   * Dashboard > Settings (#12833, Server/Utils/SelfMonitoring).
   */
  SelfMonitoringTurnedOn = "SelfMonitoringTurnedOn",
  SelfMonitoringTurnedOff = "SelfMonitoringTurnedOff",
  /*
   * The failed jobs of a queue a master admin retried or discarded on
   * OneUptime Health (#12933, Server/Utils/QueueFailedJobsAudit).
   */
  FailedJobsRetried = "FailedJobsRetried",
  FailedJobsDiscarded = "FailedJobsDiscarded",
  /*
   * A fix a master admin ran from a finding of OneUptime Health (#12802,
   * Server/Utils/InstallationHealthActionAudit). Retrying a queue's failed
   * jobs from one is recorded as FailedJobsRetried.
   */
  ClickHousePruningTurnedOn = "ClickHousePruningTurnedOn",
  TestEmailSent = "TestEmailSent",
  PendingMigrationsRun = "PendingMigrationsRun",
  ClickHouseMutationKilled = "ClickHouseMutationKilled",
  PostgresProcessEnded = "PostgresProcessEnded",
  // ENCRYPTION_SECRET made the database's key, the old one lost for good (#13026).
  EncryptionSecretAdopted = "EncryptionSecretAdopted",
}

export enum InstanceHealthLogStatus {
  NotificationActive = "NotificationActive",
  Resolved = "Resolved",
  Running = "Running",
  WaitingForReclaim = "WaitingForReclaim",
  Succeeded = "Succeeded",
  Partial = "Partial",
  TargetUnreachable = "TargetUnreachable",
  Failed = "Failed",
}

const decimalNumberTransformer: {
  to: (value: number | null | undefined) => number | null | undefined;
  from: (value: string | number | null | undefined) => number | undefined;
} = {
  to: (value: number | null | undefined): number | null | undefined => {
    return value;
  },
  from: (value: string | number | null | undefined): number | undefined => {
    if (value === undefined || value === null) {
      return undefined;
    }

    return typeof value === "number" ? value : Number(value);
  },
};

/*
 * Internal, instance-wide audit trail for capacity notifications and automatic
 * ClickHouse pruning. It intentionally has no CRUD API: root services write
 * it and the custom master-admin health endpoint reads it.
 */
@TableAccessControl({
  create: [],
  read: [],
  delete: [],
  update: [],
})
@TableMetadata({
  tableName: "InstanceHealthLog",
  singularName: "Instance Health Log",
  pluralName: "Instance Health Logs",
  icon: IconProp.Logs,
  tableDescription:
    "Internal log of instance capacity notifications and automatic data-pruning work.",
})
@TimeOrderedIds()
@Entity({
  name: "InstanceHealthLog",
})
@Index(["eventType", "createdAt"])
export default class InstanceHealthLog extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(InstanceHealthLogEventType),
    title: "Event Type",
    description: "The instance-health event represented by this log entry.",
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public eventType?: InstanceHealthLogEventType = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(InstanceHealthLogStatus),
    title: "Status",
    description: "Current or final status of the instance-health work.",
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public status?: InstanceHealthLogStatus = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.VeryLongText,
    title: "Message",
    description: "Human-readable summary of the event or work performed.",
  })
  @Column({
    nullable: false,
    type: ColumnType.VeryLongText,
  })
  public message?: string = undefined;

  /*
   * The message as words each reader's language writes (#12803): one of
   * the templates of Types/InstallationHealth/InstanceHealthLogWords, and
   * the values that fill it. OneUptime Health > Instance Logs writes it in
   * the reader's language; a row without it - written before, or by a
   * check that keeps no words - shows its message, in English.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    title: "Message Template",
    description:
      "The message's template, in English with {{placeholders}}, which the Admin Dashboard writes in the reader's language.",
  })
  @Column({
    nullable: true,
    type: ColumnType.VeryLongText,
  })
  public messageTemplate?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Message Values",
    description: "The values that fill the message's template.",
  })
  @Column({
    nullable: true,
    type: ColumnType.JSON,
  })
  public messageValues?: JSONObject = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Completed At",
    description: "When this instance-health operation reached a final state.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public completedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Next Check At",
    description:
      "Earliest time capacity should be checked again while ClickHouse reclaims inactive parts.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public nextCheckAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Capacity Before (%)",
    description: "Highest ClickHouse node capacity before the operation.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Decimal,
    transformer: decimalNumberTransformer,
  })
  public capacityBeforePercent?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Capacity After (%)",
    description: "Highest ClickHouse node capacity after the operation.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Decimal,
    transformer: decimalNumberTransformer,
  })
  public capacityAfterPercent?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Threshold (%)",
    description: "Configured capacity threshold used for this event.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Number,
  })
  public thresholdPercent?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Target (%)",
    description: "Configured capacity target for pruning work.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Number,
  })
  public targetPercent?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.BigNumber,
    title: "Estimated Freed Bytes",
    description: "Estimated number of bytes freed by the pruning work.",
  })
  @Column({
    nullable: true,
    type: ColumnType.BigNumber,
    transformer: {
      to: (value: number | undefined): string | undefined => {
        if (value === undefined || value === null) {
          return undefined;
        }

        return value.toString();
      },
      from: (value: string | undefined): number | undefined => {
        if (value === undefined || value === null) {
          return undefined;
        }

        return Number(value);
      },
    },
  })
  public estimatedFreedBytes?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Metadata",
    description:
      "Structured details about affected nodes, tables, partitions, and errors.",
  })
  @Column({
    nullable: true,
    type: ColumnType.JSON,
  })
  public metadata?: JSONObject = undefined;
}
