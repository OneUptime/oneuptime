import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TimeOrderedIds from "../../Types/Database/TimeOrderedIds";
import IconProp from "../../Types/Icon/IconProp";

// Numeric columns come back from Postgres as strings.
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
 * How close this server was to each of its limits, an hour at a time
 * (#12799): what OneUptime Health > Capacity draws its 30-day trends from,
 * and forecasts when each limit runs out by. The Workers' capacity job
 * writes one row an hour for each limit it reads - a ClickHouse disk, a
 * Valkey, a queue, PostgreSQL's connections, a global probe - and deletes
 * the rows older than 400 days.
 *
 * Instance-wide and internal, like InstanceHealthLog: no project, and no
 * CRUD API. Root services write it, and the master-admin health endpoints
 * read it.
 */
@TableAccessControl({
  create: [],
  read: [],
  delete: [],
  update: [],
})
@TableMetadata({
  tableName: "InstanceCapacitySample",
  singularName: "Instance Capacity Sample",
  pluralName: "Instance Capacity Samples",
  icon: IconProp.ChartBar,
  tableDescription:
    "Hourly samples of how close this server is to each of its limits, for the capacity trends and forecasts.",
})
@TimeOrderedIds()
export default class InstanceCapacitySample extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    title: "Check",
    description:
      "The capacity check sampled (Types/InstanceCapacity): clickhouse-disk, valkey-memory and so on.",
  })
  public check?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.LongText,
    title: "Scope",
    description:
      "What of the check was sampled: a ClickHouse node's disk, a Valkey, a queue, a probe.",
  })
  public scope?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Number,
    title: "Value",
    description:
      "How much was used when it was sampled: bytes, connections, milliseconds or late monitors.",
  })
  public value?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Limit",
    description:
      "Where its limit was, in the same unit; empty when it had none, as a Valkey with no maxmemory.",
  })
  public limit?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Date,
    title: "Sampled At",
    description: "When it was sampled.",
  })
  public sampledAt?: Date = undefined;
}
