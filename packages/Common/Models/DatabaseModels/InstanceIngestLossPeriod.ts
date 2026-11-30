import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import ColumnType from "../../Types/Database/ColumnType";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import IconProp from "../../Types/Icon/IconProp";
import { Column, Entity, Index } from "typeorm";

/*
 * When this OneUptime instance received telemetry it could not store
 * (2026-11-27).
 *
 * The receiving ledger (InstanceReceivingPeriod) says when OneUptime was
 * down. It cannot say when OneUptime was up, answered a batch 2xx, and then
 * lost it: ClickHouse refusing a job's rows until the job ran out of tries,
 * a body whose time in Valkey ran out before its job ran, or the queue's
 * Valkey losing every batch it held (TelemetryQueueLossWatch). Silence-based
 * checks then held the missing data against the resources it came from -
 * heartbeat and Host monitors paged for services that were up.
 *
 * So every such loss is recorded here (TelemetryIngestLoss): a row is one
 * stretch of losses, from the earliest arrival of a batch lost in it to the
 * latest loss, and ReceivingCoverage treats it as time OneUptime was not
 * receiving - no verdict that rests on silence, no availability chart, holds
 * it against a resource.
 *
 * Written with the database's clock, like the receiving ledger.
 * Instance-wide (no project) and internal: root services write and read it,
 * and it has no CRUD API.
 */
@TableAccessControl({
  create: [],
  read: [],
  delete: [],
  update: [],
})
@TableMetadata({
  tableName: "InstanceIngestLossPeriod",
  singularName: "Instance Ingest Loss Period",
  pluralName: "Instance Ingest Loss Periods",
  icon: IconProp.Heartbeat,
  tableDescription:
    "Internal record of the stretches of time this instance received telemetry it could not store.",
})
@Entity({
  name: "InstanceIngestLossPeriod",
})
export default class InstanceIngestLossPeriod extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Date,
    title: "Started At",
    description:
      "When the earliest batch lost in this stretch reached OneUptime.",
  })
  @Index()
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
    title: "Last Lost At",
    description:
      "When the latest loss of this stretch was recorded: data that reached OneUptime up to then may be missing.",
  })
  @Index()
  @Column({
    nullable: false,
    type: ColumnType.Date,
  })
  public lastLostAt?: Date = undefined;
}
