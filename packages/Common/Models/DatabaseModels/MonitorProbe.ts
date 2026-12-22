import Monitor from "./Monitor";
import Probe from "./Probe";
import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import OwnedThrough from "../../Types/Database/AccessControl/OwnedThrough";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import CanAccessIfCanReadOn from "../../Types/Database/CanAccessIfCanReadOn";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import ServerOwned from "../../Types/Database/ServerOwned";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import Dictionary from "../../Types/Dictionary";
import IconProp from "../../Types/Icon/IconProp";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import ProbeMonitorResponse from "../../Types/Probe/ProbeMonitorResponse";

export type MonitorStepProbeResponse = Dictionary<ProbeMonitorResponse>;

@EnableDocumentation()
@CanAccessIfCanReadOn("monitor")
@TenantColumn("projectId")
/*
 * Every probe claim moves `nextPingAt`, which is indexed, so no claim is a
 * HOT update: each one writes an entry into every index on this table. So
 * no index here repeats the leading columns of another. These composites
 * also serve every read by `monitorId` or `probeId` alone, and the ON
 * DELETE CASCADE of a monitor or a probe; the bare `monitorId` and
 * `probeId` indexes went for that reason (OneUptime issue #7921).
 *
 * A monitor has a row for each of its probes, a handful, so
 * ("monitorId", "probeId") serves its reads within its project too:
 * ("monitorId", "projectId"), which led with the same column, went for that
 * reason, and with it one of every claim's five index writes (OneUptime
 * issue #12208).
 *
 * The scheduler's hot path, the probe claim
 * (MonitorProbeService.claimMonitorProbesForProbing), reads a probe's due
 * rows from ("probeId", "isEnabled", "nextPingAt", "lastPingAt") in its
 * order: oldest due first, and of rows due at the same moment the one
 * handed out longest ago first (OneUptime issue #11386). Both columns are
 * written by every claim already, so the wider key costs no write.
 */
/*
 * A monitor's probes, within its project or not, and its delete's cascade
 * Scheduler hot path: a probe's due rows, in the order the claim hands them out
 */
@TableAccessControl({
  create: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.CreateMonitorProbe,
  ],
  read: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.Viewer,
    Permission.MonitorAdmin,
    Permission.MonitorMember,
    Permission.MonitorViewer,
    Permission.ReadMonitorProbe,
  ],
  delete: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.DeleteMonitorProbe,
  ],
  update: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.EditMonitorProbe,
  ],
})
@CrudApiEndpoint(new Route("/monitor-probe"))
@TableMetadata({
  tableName: "MonitorProbe",
  singularName: "Monitor Probe",
  pluralName: "Monitor Probes",
  icon: IconProp.Signal,
  tableDescription:
    "Add probes to monitor your resource from multiple locations around the world.",
})
@OwnedThrough("monitorId", Monitor)
export default class MonitorProbe extends BaseModel {
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateMonitorProbe,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.MonitorAdmin,
      Permission.MonitorMember,
      Permission.MonitorViewer,
      Permission.ReadMonitorProbe,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to Project Resource in which this object belongs",
    example: "5f8b9c0d-e1a2-4b3c-8d5e-6f7a8b9c0d1e",
  })
  public project?: Project = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateMonitorProbe,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.MonitorAdmin,
      Permission.MonitorMember,
      Permission.MonitorViewer,
      Permission.ReadMonitorProbe,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of your OneUptime Project in which this object belongs",
    example: "5f8b9c0d-e1a2-4b3c-8d5e-6f7a8b9c0d1e",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateMonitorProbe,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.MonitorAdmin,
      Permission.MonitorMember,
      Permission.MonitorViewer,
      Permission.ReadMonitorProbe,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.MonitorAdmin,
      Permission.MonitorMember,
      Permission.EditMonitorProbe,
    ],
  })
  @TableColumn({
    manyToOneRelationColumn: "probeId",
    type: TableColumnType.Entity,
    modelType: Probe,
    title: "Probe",
    description: "Relation to Probe Resource in which this object belongs",
    example: "a1b2c3d4-e5f6-7890-ab12-cd3456ef7890",
  })
  public probe?: Probe = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateMonitorProbe,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.MonitorAdmin,
      Permission.MonitorMember,
      Permission.MonitorViewer,
      Permission.ReadMonitorProbe,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.MonitorAdmin,
      Permission.MonitorMember,
      Permission.EditMonitorProbe,
    ],
  })
  /*
   * No bare @Index() here on purpose: ("probeId", "isEnabled", "nextPingAt",
   * "lastPingAt") declared on the class leads with this column.
   */
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Probe ID",
    description: "ID of your OneUptime Probe in which this object belongs",
    example: "a1b2c3d4-e5f6-7890-ab12-cd3456ef7890",
  })
  public probeId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateMonitorProbe,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.MonitorAdmin,
      Permission.MonitorMember,
      Permission.MonitorViewer,
      Permission.ReadMonitorProbe,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "monitorId",
    type: TableColumnType.Entity,
    modelType: Monitor,
    title: "Monitor",
    description: "Relation to Monitor Resource in which this object belongs",
    example: "2c3d4e5f-6a7b-8c9d-0e1f-2a3b4c5d6e7f",
  })
  public monitor?: Monitor = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateMonitorProbe,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.MonitorAdmin,
      Permission.MonitorMember,
      Permission.MonitorViewer,
      Permission.ReadMonitorProbe,
    ],
    update: [],
  })
  /*
   * No bare @Index() here on purpose: ("monitorId", "probeId") declared on
   * the class leads with this column.
   */
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Monitor ID",
    description: "ID of your OneUptime Monitor in which this object belongs",
    example: "2c3d4e5f-6a7b-8c9d-0e1f-2a3b4c5d6e7f",
  })
  public monitorId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.MonitorAdmin,
      Permission.MonitorMember,
      Permission.CreateMonitorProbe,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.MonitorAdmin,
      Permission.MonitorMember,
      Permission.MonitorViewer,
      Permission.ReadMonitorProbe,
    ],

    update: [],
  })
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    example: "2024-01-15T10:30:00.000Z",
    description: "When the probe last checked the monitor. Set by OneUptime.",
    serverOwned: ServerOwned.Always,
  })
  public lastPingAt?: Date = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.MonitorAdmin,
      Permission.MonitorMember,
      Permission.CreateMonitorProbe,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.MonitorAdmin,
      Permission.MonitorMember,
      Permission.MonitorViewer,
      Permission.ReadMonitorProbe,
    ],
    update: [],
  })
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    example: "2024-01-15T10:35:00.000Z",
    description:
      "When the probe checks the monitor next. Set by OneUptime: right away for a new one, then on the monitor's interval.",
    serverOwned: ServerOwned.Always,
  })
  public nextPingAt?: Date = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateMonitorProbe,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.MonitorAdmin,
      Permission.MonitorMember,
      Permission.MonitorViewer,
      Permission.ReadMonitorProbe,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Created by User",
    description:
      "Relation to User who created this object (if this object was created by a User)",
    example: "3d4e5f6a-7b8c-9d0e-1f2a-3b4c5d6e7f8a",
  })
  public createdByUser?: User = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateMonitorProbe,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.MonitorAdmin,
      Permission.MonitorMember,
      Permission.MonitorViewer,
      Permission.ReadMonitorProbe,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created by User ID",
    description:
      "User ID who created this object (if this object was created by a User)",
    example: "3d4e5f6a-7b8c-9d0e-1f2a-3b4c5d6e7f8a",
  })
  public createdByUserId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateMonitorProbe,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.MonitorAdmin,
      Permission.MonitorMember,
      Permission.MonitorViewer,
      Permission.ReadMonitorProbe,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.MonitorAdmin,
      Permission.MonitorMember,
      Permission.EditMonitorProbe,
    ],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.Boolean,
    defaultValue: true,
    example: true,
    description: "When on, the probe checks the monitor.",
  })
  public isEnabled?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.MonitorAdmin,
      Permission.MonitorMember,
      Permission.MonitorViewer,
      Permission.ReadMonitorProbe,
    ],
    update: [],
  })
  @TableColumn({
    volatile: true,
    isDefaultValueColumn: false,
    required: false,
    type: TableColumnType.JSON,
    example: {
      "step-1": {
        isSuccess: true,
        responseTimeInMs: 245,
        statusCode: 200,
      },
    },
  })
  public lastMonitoringLog?: MonitorStepProbeResponse = undefined;

  /*
   * Each step's last check time and response time - the monitoredAt and
   * responseTimeInMs of its check in lastMonitoringLog, by step id - kept in
   * the row beside the log and written with it, so the Monitors list reads
   * them without decompressing the log (MonitorProbeLastCheckTimes, #12493).
   * Null where the log was written without it: the list reads the log then.
   * Only the server writes or reads it, and it is not indexed, so a probe's
   * result is still a HOT update. Not volatile: no one reads it through the
   * API, so no Terraform resource or data source ever holds it.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: false,
    required: false,
    type: TableColumnType.JSON,
  })
  public lastCheckTimes?: JSONObject = undefined;
}
