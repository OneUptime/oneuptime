import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import BackupDestinationType from "../../Types/Backup/BackupDestinationType";
import {
  BackupRunKind,
  BackupRunStatus,
  BackupRunTrigger,
} from "../../Types/Backup/BackupRunTypes";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableEditionAccessControl from "../../Types/Database/AccessControl/TableEditionAccessControl";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import IconProp from "../../Types/Icon/IconProp";
import { JSONArray, JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";

/*
 * One backup of the instance's databases, or one restore of a backup, and
 * how it went: queued, running (and on which step, how far), done, failed
 * (and why). Written by the Enterprise Edition's runner (ee/Server/Backup)
 * as it goes, read by the Admin Dashboard's Backups page. Master admins
 * read them; only OneUptime writes them (BackupRunService refuses anyone
 * else), and a backup is started, restored, cancelled or deleted through
 * the Enterprise Edition's routes, which do what the row says at the
 * destination as well.
 *
 * A backup's own record is its manifest at the destination
 * (BackupManifest); this row mirrors it, and is rebuilt from it after a
 * restore takes the table back in time, or on a new installation that
 * finds the backups of the one it replaces.
 */

// Sizes run past 2 GB, so the columns are bigint, read back as numbers.
const bigNumberTransformer: {
  to: (value: number | null | undefined) => string | null | undefined;
  from: (value: string | null | undefined) => number | null | undefined;
} = {
  to: (value: number | null | undefined): string | null | undefined => {
    if (value === undefined) {
      return undefined;
    }

    if (value === null) {
      return null;
    }

    return Math.trunc(value).toString();
  },
  from: (value: string | null | undefined): number | null | undefined => {
    if (value === undefined || value === null) {
      return value;
    }

    return Number(value);
  },
};

@TableEditionAccessControl({
  requiresEnterprise: true,
})
@CrudApiEndpoint(new Route("/backup-run"))
@TableMetadata({
  tableName: "BackupRun",
  singularName: "Backup Run",
  pluralName: "Backup Runs",
  icon: IconProp.Database,
  tableDescription:
    "Each backup of the instance's PostgreSQL and ClickHouse databases, and each restore of one.",
})
@TableAccessControl({
  create: [],
  read: [],
  delete: [],
  update: [],
})
export default class BackupRun extends BaseModel {
  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(BackupRunKind),
    title: "Kind",
    description: "backup, restore, or drill (a restore drill).",
  })
  public kind?: BackupRunKind = undefined;

  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(BackupRunTrigger),
    title: "Started By",
    description:
      "What started it: scheduled, manual, before-restore or found-at-destination.",
  })
  public trigger?: BackupRunTrigger = undefined;

  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(BackupRunStatus),
    title: "Status",
    description: "queued, running, succeeded, failed or cancelled.",
    defaultValue: BackupRunStatus.Queued,
    isDefaultValueColumn: true,
  })
  public status?: BackupRunStatus = undefined;

  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    title: "PostgreSQL",
    description: "Whether it backs up, or restores, PostgreSQL.",
    defaultValue: true,
    isDefaultValueColumn: true,
  })
  public includesPostgres?: boolean = undefined;

  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    title: "ClickHouse",
    description: "Whether it backs up, or restores, ClickHouse.",
    defaultValue: false,
    isDefaultValueColumn: true,
  })
  public includesClickhouse?: boolean = undefined;

  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Name",
    description:
      "A backup's folder at the destination, such as 20261024T020000Z-3f2a9c1b.",
  })
  public name?: string = undefined;

  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    title: "Location",
    description:
      "Where the backup is, such as s3://bucket/oneuptime/backups/<name>/. Never a credential.",
  })
  public location?: string = undefined;

  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(BackupDestinationType),
    title: "Destination",
    description:
      "The storage the backup is in: s3, s3-compatible, google-cloud-storage or azure-blob-storage.",
  })
  public destinationType?: BackupDestinationType = undefined;

  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Destination Fingerprint",
    description:
      "Which destination it is at (a hash of the storage, bucket and folder), to tell a previous destination's backups apart.",
  })
  public destinationFingerprint?: string = undefined;

  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Steps",
    description:
      "What the run does, step by step, with each step's status, times, progress and outcome.",
  })
  public steps?: JSONArray = undefined;

  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    title: "Started At",
    description: "When the run started.",
  })
  public startedAt?: Date = undefined;

  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    title: "Finished At",
    description: "When the run succeeded, failed or was cancelled.",
  })
  public finishedAt?: Date = undefined;

  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    title: "Heartbeat At",
    description:
      "When the worker running it last said it was alive. A running run whose heartbeat stops is failed.",
  })
  public heartbeatAt?: Date = undefined;

  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    title: "Cancel Requested At",
    description: "When a master admin asked to cancel it.",
  })
  public cancelRequestedAt?: Date = undefined;

  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    type: TableColumnType.BigPositiveNumber,
    required: false,
    title: "PostgreSQL Size (Bytes)",
    description: "The size of the PostgreSQL dump at the destination.",
  })
  public postgresSizeInBytes?: number = undefined;

  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    type: TableColumnType.BigPositiveNumber,
    required: false,
    title: "ClickHouse Size (Bytes)",
    description: "The size of the ClickHouse backup at the destination.",
  })
  public clickhouseSizeInBytes?: number = undefined;

  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Manifest",
    description:
      "A backup's manifest: versions, checksums and what it holds, as written next to it.",
  })
  public manifest?: JSONObject = undefined;

  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Runner State",
    description:
      "What the runner set up along the way (a database it restored into or set aside), so a run that stops is undone.",
  })
  public runnerState?: JSONObject = undefined;

  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    required: false,
    title: "Error",
    description:
      "Why it failed, in words an operator can act on, with credentials redacted.",
  })
  public error?: string = undefined;

  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    title: "Restored Backup ID",
    description: "For a restore or a restore drill: the backup it restores.",
  })
  public restoredBackupRunId?: ObjectID = undefined;

  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    title: "Backup Before Restore ID",
    description:
      "For a restore: the backup it took of the current data before replacing it.",
  })
  public safetyBackupRunId?: ObjectID = undefined;

  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Created By User",
    description:
      "Relation to the master admin who started it. Empty for scheduled backups.",
  })
  public createdByUser?: User = undefined;

  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created By User ID",
    description:
      "ID of the master admin who started it. Empty for scheduled backups.",
  })
  public createdByUserId?: ObjectID = undefined;
}
