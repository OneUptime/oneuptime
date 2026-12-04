import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import ColumnType from "../../Types/Database/ColumnType";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TimeOrderedIds from "../../Types/Database/TimeOrderedIds";
import IconProp from "../../Types/Icon/IconProp";
import { Column, Entity, Index } from "typeorm";

/*
 * ONE CHECK OF ONEUPTIME HEALTH BY THE WORKERS (#12786).
 *
 * Every 5 minutes the Workers ask what needs attention and record the
 * answer's periods (InstanceHealthFindingPeriod) and this row: when the
 * check ran, how many findings of each level it had, and whether every
 * check could run. The daily score is the share of a day's checks with
 * nothing to fix; a stretch with no row is one nothing checked, drawn as
 * such and never as healthy; and the newest row says whether the Workers
 * are still recording.
 *
 * Instance-wide (no project) and internal, kept 90 days: the Workers write
 * it, master admins read it through GET /admin/health/findings-history, and
 * it has no CRUD API.
 */
@TableAccessControl({
  create: [],
  read: [],
  delete: [],
  update: [],
})
@TableMetadata({
  tableName: "InstanceHealthCheckRun",
  singularName: "Instance Health Check Run",
  pluralName: "Instance Health Check Runs",
  icon: IconProp.Heartbeat,
  tableDescription:
    "Internal record of each check of OneUptime Health the Workers ran: when, and how many findings of each level it had.",
})
@TimeOrderedIds()
@Entity({
  name: "InstanceHealthCheckRun",
})
export default class InstanceHealthCheckRun extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Date,
    title: "Checked At",
    description: "When the check ran.",
  })
  @Index()
  @Column({
    nullable: false,
    type: ColumnType.Date,
  })
  public checkedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Number,
    title: "Fix Count",
    description: "How many findings of the check need fixing.",
    defaultValue: 0,
    isDefaultValueColumn: true,
  })
  @Column({
    nullable: false,
    type: ColumnType.Number,
    default: 0,
  })
  public fixCount?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Number,
    title: "Warn Count",
    description: "How many findings of the check are warnings.",
    defaultValue: 0,
    isDefaultValueColumn: true,
  })
  @Column({
    nullable: false,
    type: ColumnType.Number,
    default: 0,
  })
  public warnCount?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    title: "Is Complete",
    description:
      "Every check could run: no datastore went unanswered. A check that is not complete closes no period.",
    defaultValue: true,
    isDefaultValueColumn: true,
  })
  @Column({
    nullable: false,
    type: ColumnType.Boolean,
    default: true,
  })
  public isComplete?: boolean = undefined;
}
