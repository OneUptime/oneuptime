import AnalyticsBaseModel from "./AnalyticsBaseModel/AnalyticsBaseModel";
import Monitor from "../DatabaseModels/Monitor";
import OwnedThrough from "../../Types/Database/AccessControl/OwnedThrough";
import Route from "../../Types/API/Route";
import AnalyticsTableEngine from "../../Types/AnalyticsDatabase/AnalyticsTableEngine";
import AnalyticsTableName from "../../Types/AnalyticsDatabase/AnalyticsTableName";
import AnalyticsTableColumn from "../../Types/AnalyticsDatabase/TableColumn";
import TableColumnType from "../../Types/AnalyticsDatabase/TableColumnType";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";

/*
 * A monitor's log is read through its monitor: a caller whose grants are
 * limited to labels or to owned monitors reads the logs of the monitors
 * those reach, and a block with labels takes away the logs of the monitors
 * carrying them (ModelPermission.getReadScope).
 */
@OwnedThrough("monitorId", Monitor, { onlyParentModels: true })
export default class MonitorLog extends AnalyticsBaseModel {
  public constructor() {
    const projectIdColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "projectId",
      title: "Project ID",
      description: "ID of project",
      required: true,
      type: TableColumnType.ObjectID,
      isTenantId: true,
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.Viewer,
          Permission.MonitorAdmin,
          Permission.MonitorMember,
          Permission.MonitorViewer,
          Permission.ReadProjectMonitor,
        ],
        create: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.MonitorAdmin,
          Permission.MonitorMember,
          Permission.CreateProjectMonitor,
        ],
        update: [],
      },
    });

    const monitorIdColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "monitorId",
      title: "Monitor ID",
      description: "ID of the monitor which this logs belongs to",
      required: true,
      type: TableColumnType.ObjectID,
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.Viewer,
          Permission.MonitorAdmin,
          Permission.MonitorMember,
          Permission.MonitorViewer,
          Permission.ReadProjectMonitor,
        ],
        create: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.MonitorAdmin,
          Permission.MonitorMember,
          Permission.CreateProjectMonitor,
        ],
        update: [],
      },
    });

    const timeColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "time",
      codec: [{ codec: "DoubleDelta" }, { codec: "ZSTD", level: 1 }],
      title: "Time",
      description: "When was the log created?",
      required: true,
      type: TableColumnType.DateTime64,
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.Viewer,
          Permission.MonitorAdmin,
          Permission.MonitorMember,
          Permission.MonitorViewer,
          Permission.ReadProjectMonitor,
        ],
        create: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.MonitorAdmin,
          Permission.MonitorMember,
          Permission.CreateProjectMonitor,
        ],
        update: [],
      },
    });

    const logBodyColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "logBody",
      title: "Log Body",
      description: "The body of the log",
      required: true,
      defaultValue: {},
      type: TableColumnType.JSON,
      codec: { codec: "ZSTD", level: 3 },
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.Viewer,
          Permission.MonitorAdmin,
          Permission.MonitorMember,
          Permission.MonitorViewer,
          Permission.ReadProjectMonitor,
        ],
        create: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.MonitorAdmin,
          Permission.MonitorMember,
          Permission.CreateProjectMonitor,
        ],
        update: [],
      },
    });

    const retentionDateColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "retentionDate",
      codec: [{ codec: "DoubleDelta" }, { codec: "ZSTD", level: 1 }],
      title: "Retention Date",
      description:
        "Date after which this row is eligible for TTL deletion: when the row was written (createdAt) plus the installation's monitor log retention. Set by the server, on ingest and on create.",
      required: true,
      type: TableColumnType.Date,
      defaultValue: undefined,
    });

    super({
      tableName: AnalyticsTableName.MonitorLog,
      tableEngine: AnalyticsTableEngine.MergeTree,
      singularName: "Monitor Log",
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.Viewer,
          Permission.MonitorAdmin,
          Permission.MonitorMember,
          Permission.MonitorViewer,
          Permission.ReadProjectMonitor,
        ],
        create: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.MonitorAdmin,
          Permission.MonitorMember,
          Permission.CreateProjectMonitor,
        ],
        update: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.MonitorAdmin,
          Permission.MonitorMember,
          Permission.EditProjectMonitor,
        ],
        delete: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.MonitorAdmin,
          Permission.MonitorMember,
          Permission.DeleteProjectMonitor,
        ],
      },
      pluralName: "Monitor Logs",
      crudApiPath: new Route("/monitor-log"),
      enableMCP: true,
      tableColumns: [
        projectIdColumn,
        monitorIdColumn,
        timeColumn,
        logBodyColumn,
        retentionDateColumn,
      ],
      projections: [],
      /*
       * Monitor first (#12229): every read of a monitor's logs - its Logs
       * tab, its overview - is one monitor, newest first, so the key finds
       * that monitor's rows and reads only the page's, where (projectId,
       * time, monitorId) read the project's rows until the page was full,
       * and every row in retention for a monitor with less than a page of
       * them. A monitor's checks, written side by side, also compress
       * several times better. A read across the project's monitors by time
       * alone, which nothing in the product makes, no longer skips the
       * rest of a day.
       */
      sortKeys: ["projectId", "monitorId", "time"],
      primaryKeys: ["projectId", "monitorId", "time"],
      partitionKey: "toYYYYMMDD(time)",
      // Shard by monitorId so a monitor's logs co-locate; spreads across shards.
      shardingKey: "cityHash64(monitorId)",
      tableSettings:
        "ttl_only_drop_parts = 1, non_replicated_deduplication_window = 10000",
      ttlExpression: "retentionDate DELETE",
      defaultSortColumn: "time",
    });
  }

  public get projectId(): ObjectID | undefined {
    return this.getColumnValue("projectId") as ObjectID | undefined;
  }

  public set projectId(v: ObjectID | undefined) {
    this.setColumnValue("projectId", v);
  }

  public get monitorId(): ObjectID | undefined {
    return this.getColumnValue("monitorId") as ObjectID | undefined;
  }

  public set monitorId(v: ObjectID | undefined) {
    this.setColumnValue("monitorId", v);
  }

  public get time(): Date | undefined {
    return this.getColumnValue("time") as Date | undefined;
  }
  public set time(v: Date | undefined) {
    this.setColumnValue("time", v);
  }
  public get logBody(): JSONObject | undefined {
    return this.getColumnValue("logBody") as JSONObject | undefined;
  }
  public set logBody(v: JSONObject | undefined) {
    this.setColumnValue("logBody", v);
  }

  public get retentionDate(): Date | undefined {
    return this.getColumnValue("retentionDate") as Date | undefined;
  }

  public set retentionDate(v: Date | undefined) {
    this.setColumnValue("retentionDate", v);
  }
}
