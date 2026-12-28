import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import IconProp from "../../Types/Icon/IconProp";
import { JSONObject } from "../../Types/JSON";

/*
 * A finding's level (InstallationHealthLevel), written out so that every
 * page that loads this model does not load OneUptime Health's checks too.
 */
export const INSTANCE_HEALTH_FINDING_LEVELS: ReadonlyArray<string> = [
  "fix",
  "warn",
];

/*
 * ONE PERIOD OF ONE FINDING OF ONEUPTIME HEALTH (#12786).
 *
 * From the first check of the Workers that saw a finding to the first that
 * no longer did (InstallationHealthHistory): a finding that came and went
 * overnight is still here in the morning, with when it began, when it
 * cleared and what it said at its worst.
 *
 * Keyed by the finding's id, whoever adds the finding: a period of
 * "global-probe-behind-<id>" is that probe's. At most one period of a key is
 * open at a time (IDX_instance_health_finding_period_open_key), so two
 * replicas can never open the same finding twice. Kept for 90 days after it
 * was last seen; a finding still open is kept however long it has been.
 *
 * Instance-wide (no project) and internal: the Workers write it, master
 * admins read it through GET /admin/health/findings-history, and it has no
 * CRUD API.
 */
@TableAccessControl({
  create: [],
  read: [],
  delete: [],
  update: [],
})
@TableMetadata({
  tableName: "InstanceHealthFindingPeriod",
  singularName: "Instance Health Finding Period",
  pluralName: "Instance Health Finding Periods",
  icon: IconProp.Heartbeat,
  tableDescription:
    "Internal record of when each finding of OneUptime Health was there, from the first check that saw it to the first that did not.",
})
export default class InstanceHealthFindingPeriod extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.LongText,
    title: "Finding Key",
    description:
      "The finding's id, with what tells one of its kind from another: global-probe-behind-<probe id>, valkey-memory-queue.",
  })
  public findingKey?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.LongText,
    title: "Finding Kind",
    description:
      "The kind of finding, when it was recorded: the longest finding id its key starts with, or the key itself.",
  })
  public findingId?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: [...INSTANCE_HEALTH_FINDING_LEVELS],
    title: "Level",
    description: "The worst level the finding had in this period: fix or warn.",
  })
  public level?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: [...INSTANCE_HEALTH_FINDING_LEVELS],
    title: "Last Level",
    description: "The finding's level when it was last seen.",
  })
  public lastLevel?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Date,
    title: "Opened At",
    description: "When the first check of this period saw the finding.",
  })
  public openedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Date,
    title: "Last Seen At",
    description: "When a check last saw the finding.",
  })
  /*
   * Not indexed: it moves with every check of an open period, and an index
   * by it would keep each of those updates from being HOT
   * (Docs/migrations/README.md). Reads and pruning go by closedAt.
   */
  public lastSeenAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Cleared At",
    description:
      "The first check after the last sighting that did not see the finding. Empty while the latest check saw it.",
  })
  public clearedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Closed At",
    description:
      "When the period ended: its Cleared At, once enough checks in a row did not see the finding. Empty while it is open.",
  })
  public closedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Number,
    title: "Check Count",
    description: "How many checks saw the finding in this period.",
    defaultValue: 1,
    isDefaultValueColumn: true,
  })
  public checkCount?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Number,
    title: "Clear Check Count",
    description:
      "How many checks in a row, each able to run every check, have not seen the finding since it was last seen.",
    defaultValue: 0,
    isDefaultValueColumn: true,
  })
  public clearCheckCount?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.JSON,
    title: "Worst Finding",
    description:
      "The finding as the first check of its worst level reported it: its words, values and fix.",
  })
  public worstFinding?: JSONObject = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.JSON,
    title: "Last Finding",
    description:
      "The finding as the latest check that saw it reported it: its words, values and fix.",
  })
  public lastFinding?: JSONObject = undefined;
}
