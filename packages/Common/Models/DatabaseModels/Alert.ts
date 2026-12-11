import AlertEpisode from "./AlertEpisode";
import AlertSeverity from "./AlertSeverity";
import AlertState from "./AlertState";
import CephCluster from "./CephCluster";
import StorageArray from "./StorageArray";
import CloudResource from "./CloudResource";
import DatabaseServer from "./DatabaseServer";
import DockerHost from "./DockerHost";
import DockerResource from "./DockerResource";
import PodmanHost from "./PodmanHost";
import PodmanResource from "./PodmanResource";
import Host from "./Host";
import KubernetesCluster from "./KubernetesCluster";
import KubernetesContainer from "./KubernetesContainer";
import KubernetesResource from "./KubernetesResource";
import Label from "./Label";
import Monitor from "./Monitor";
import MonitorStatus from "./MonitorStatus";
import NetworkDevice from "./NetworkDevice";
import OnCallDutyPolicy from "./OnCallDutyPolicy";
import Probe from "./Probe";
import Project from "./Project";
import ProxmoxCluster from "./ProxmoxCluster";
import XcpNgPool from "./XcpNgPool";
import OpenStackCloud from "./OpenStackCloud";
import VMwareVCenter from "./VMwareVCenter";
import IoTFleet from "./IoTFleet";
import DockerSwarmCluster from "./DockerSwarmCluster";
import Service from "./Service";
import ServiceLevelObjective from "./ServiceLevelObjective";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import OperationalResource from "../../Types/Database/AccessControl/OperationalResource";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import AccessControlColumn from "../../Types/Database/AccessControlColumn";
import ColumnLength from "../../Types/Database/ColumnLength";
import ColumnType from "../../Types/Database/ColumnType";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import EnableMCP from "../../Types/Database/EnableMCP";
import EnableAuditLog from "../../Types/Database/EnableAuditLog";
import EnableWorkflow from "../../Types/Database/EnableWorkflow";
import MultiTenentQueryAllowed from "../../Types/Database/MultiTenentQueryAllowed";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import ServerOwned from "../../Types/Database/ServerOwned";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import UNSYNCHRONIZED_INDEX from "../../Types/Database/UnsynchronizedIndex";
import IconProp from "../../Types/Icon/IconProp";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import InvestigationNotStartedReason from "../../Types/AI/InvestigationNotStartedReason";
import Permission from "../../Types/Permission";
import {
  Column,
  Entity,
  Index,
  JoinColumn,
  JoinTable,
  ManyToMany,
  ManyToOne,
} from "typeorm";
import { TelemetryQuery } from "../../Types/Telemetry/TelemetryQuery";
import NotificationRuleWorkspaceChannel from "../../Types/Workspace/NotificationRules/NotificationRuleWorkspaceChannel";

@OperationalResource()
@EnableDocumentation()
@EnableMCP()
@AccessControlColumn("labels")
@MultiTenentQueryAllowed(true)
@TenantColumn("projectId")
@TableAccessControl({
  create: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.AlertAdmin,
    Permission.AlertMember,
    Permission.CreateAlert,
  ],
  read: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.Viewer,
    Permission.AlertAdmin,
    Permission.AlertMember,
    Permission.AlertViewer,
    Permission.ReadAlert,
  ],
  delete: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.AlertAdmin,
    Permission.AlertMember,
    Permission.DeleteAlert,
  ],
  update: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.AlertAdmin,
    Permission.AlertMember,
    Permission.EditAlert,
  ],
})
@CrudApiEndpoint(new Route("/alert"))
/*
 * The alerts whose owners are not yet told of their creation, by when they
 * were created, as findCreatedNotificationsDue reads them: only those - the
 * index stays a few pages however many alerts were told of before
 * (#12215).
 */
@Index(["createdAt", "_id"], {
  where: '"isOwnerNotifiedOfAlertCreation" = false AND "deletedAt" IS NULL',
})
@Entity({
  name: "Alert",
})
@EnableWorkflow({
  create: true,
  delete: true,
  update: true,
  read: true,
})
@EnableAuditLog()
@TableMetadata({
  tableName: "Alert",
  singularName: "Alert",
  pluralName: "Alerts",
  icon: IconProp.Alert,
  tableDescription: "Manage alerts for your project",
  enableRealtimeEventsOn: {
    create: true,
    update: true,
    delete: true,
  },
})
/*
 * Partial covering index for active/state-filtered Alert COUNT(*) queries
 * (SideMenu active badge, Home overview, Active Alerts list, Header bell
 * single- and multi-project counts, #11923), owned by
 * OptimizeAlertAndIncidentCountIndexes1809351000000:
 *   ("currentAlertStateId", "projectId") INCLUDE ("isPrivate", "_id")
 *   WHERE "deletedAt" IS NULL
 * Leading with currentAlertStateId lets both single-project IN (...) and
 * multi-project OR / LEFT JOIN AlertState counts seek strictly over the
 * queried states instead of scanning historical resolved rows, while
 * INCLUDE ("isPrivate", "_id") and WHERE "deletedAt" IS NULL enable
 * index-only scans with zero heap fetches for both admins and non-admin
 * members subject to AlertPrivacyFilter. Replaces the non-partial
 * ("projectId", "currentAlertStateId") index. TypeORM's @Index decorator
 * cannot express INCLUDE (...), so UNSYNCHRONIZED_INDEX keeps the schema
 * builder from dropping it.
 */
@Index("IDX_alert_state_project_active", ["currentAlertStateId", "projectId"], {
  ...UNSYNCHRONIZED_INDEX,
  where: '"deletedAt" IS NULL',
})
/*
 * Partial covering index for project-wide Alert COUNT(*) queries (All Alerts
 * list capped and uncapped counts, /alert/count, #11923), owned by
 * OptimizeAlertAndIncidentCountIndexes1809351000000:
 *   ("projectId", "isPrivate") INCLUDE ("_id")
 *   WHERE "deletedAt" IS NULL
 * Enables index-only scans with zero heap fetches for both admins and
 * non-admin members without indexing currentAlertStateId (keeping state
 * transitions HOT-update friendly), createdAt (preserving the
 * ("projectId", "createdAt") list-page index plan), or _id as a key column
 * (keeping primary-key lookups for PagedFind row hydration on Alert_pkey).
 */
@Index("IDX_alert_project_active_count", ["projectId", "isPrivate"], {
  ...UNSYNCHRONIZED_INDEX,
  where: '"deletedAt" IS NULL',
})
/*
 * The Alerts list, newest first - the order every read of alerts takes
 * when it asks for none (DatabaseService.getReadSort): the page's ids are
 * read in this index's order, ten at a time, instead of sorting every
 * alert of the project. It also serves every read by project and
 * the ON DELETE CASCADE of a project, which is why the column has no bare
 * index of its own.
 */
@Index(["projectId", "createdAt"])
/*
 * Every project's alerts by age, oldest first: how the Workers job
 * Monitor:TrimAgedStoredChecks finds the alerts whose check has been kept in
 * full long enough (AgedStoredChecks, #12203), from where its last run
 * stopped, without reading the whole table. The index above serves one
 * project's alerts only.
 */
@Index(["createdAt"])
/*
 * The alerts an investigation rule makes OneUptime AI wait on: a handful at
 * any moment, so the index holds only them, and the rule-wait job's "wait
 * ended" read (aiInvestigationWaitUntil <= now) implies its predicate.
 */
@Index(["aiInvestigationWaitUntil"], {
  where: '"aiInvestigationWaitUntil" IS NOT NULL AND "deletedAt" IS NULL',
})
/*
 * The alerts a grouping rule holds back until enough matching alerts are
 * ongoing to open an episode (issue #5374), newest first by group: what the
 * grouping engine reads when the next alert of the group arrives. Only
 * alerts that waited are in it.
 */
@Index(["groupingWaitKey", "createdAt"], {
  where: '"groupingWaitKey" IS NOT NULL AND "deletedAt" IS NULL',
})
/*
 * The alerts whose owners' "Alert Created" notification is held for their
 * owners (CreatedNotificationHold): the few being created at any moment, so
 * the index holds only them, and the Created job's read of a hold nobody
 * let go (createdNotificationHeldAt <= then) implies its predicate.
 */
@Index(["createdNotificationHeldAt"], {
  where: '"createdNotificationHeldAt" IS NOT NULL AND "deletedAt" IS NULL',
})
export default class Alert extends BaseModel {
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to Project Resource in which this object belongs",
  })
  @ManyToOne(
    () => {
      return Project;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "projectId" })
  public project?: Project = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [],
  })
  /*
   * No bare @Index() here on purpose: the composites on the class lead with
   * this column ("projectId", "createdAt" first), and serve every read by it
   * and the ON DELETE CASCADE of a project. Another would cost every insert
   * and every state change one more index write for nothing.
   */
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of your OneUptime Project in which this object belongs",
    example: "5f8b9c0d-e1a2-4b3c-8d5e-6f7a8b9c0d1e",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @Index()
  @TableColumn({
    required: true,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
    title: "Title",
    description: "Title of this alert",
    example: "High CPU usage detected on production server",
  })
  @Column({
    nullable: false,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public title?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Markdown,
    title: "Description",
    description:
      "Short description of this alert. This will be visible on the status page. This is in markdown.",
    example:
      "CPU usage has exceeded 90% threshold for the past 5 minutes. Immediate investigation required.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Markdown,
  })
  public description?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @Index()
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Impact Started At",
    description:
      "When customer impact actually began. Left blank until someone records it - never inferred, because a guessed value is worse than no value.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public impactStartedAt?: Date = undefined;

  /*
   * When an on-call policy or a direct page first notified somebody about
   * this alert (FirstPagedAt). Written once, by OneUptime, and never moved:
   * no caller may write it.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "First Paged At",
    description:
      "When an on-call policy or a direct page first notified someone about this alert. Empty until someone is paged. Set by OneUptime.",
    example: "2024-01-15T09:32:00.000Z",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public firstPagedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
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
  })
  @ManyToOne(
    () => {
      return User;
    },
    {
      eager: false,
      nullable: true,
      createForeignKeyConstraints: false,
    },
  )
  @JoinColumn({ name: "createdByUserId" })
  public createdByUser?: User = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created by User ID",
    description:
      "User ID who created this object (if this object was created by a User)",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public createdByUserId?: ObjectID = undefined;

  // monitor this alert was created for.

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    manyToOneRelationColumn: "monitorId",
    type: TableColumnType.Entity,
    modelType: Monitor,
    title: "Monitor",
    description: "Relation to monitor this alert belongs to",
  })
  @ManyToOne(
    () => {
      return Monitor;
    },
    {
      cascade: false,
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "monitorId" })
  public monitor?: Monitor = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Monitor ID",
    description: "ID of the monitor this alert belongs to",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public monitorId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: OnCallDutyPolicy,
    title: "On-Call Policies",
    description: "List of on-call policies affected by this alert.",
    serverOwned: ServerOwned.Shared,
  })
  @ManyToMany(
    () => {
      return OnCallDutyPolicy;
    },
    { eager: false },
  )
  @JoinTable({
    name: "AlertOnCallDutyPolicy",
    inverseJoinColumn: {
      name: "onCallDutyPolicyId",
      referencedColumnName: "_id",
    },
    joinColumn: {
      name: "alertId",
      referencedColumnName: "_id",
    },
  })
  public onCallDutyPolicies?: Array<OnCallDutyPolicy> = undefined; // on-call duty policies affected by this alert.

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: Host,
    title: "Hosts",
    description: "List of hosts affected by this alert.",
  })
  @ManyToMany(
    () => {
      return Host;
    },
    { eager: false },
  )
  @JoinTable({
    name: "AlertHost",
    inverseJoinColumn: {
      name: "hostId",
      referencedColumnName: "_id",
    },
    joinColumn: {
      name: "alertId",
      referencedColumnName: "_id",
    },
  })
  public hosts?: Array<Host> = undefined; // hosts affected by this alert.

  /*
   * The routers, switches, firewalls and access points this alert is
   * about (issue #5341): picked under Other Affected Resources, linked by the
   * network device monitors that watch them, and by OneUptime AI from a
   * device's page. Lazy: NetworkDevice and Monitor import each other, and
   * this model imports Monitor (see modelTypeThunk).
   */
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelTypeThunk: () => {
      return NetworkDevice;
    },
    title: "Network Devices",
    description: "List of network devices affected by this alert.",
  })
  @ManyToMany(
    () => {
      return NetworkDevice;
    },
    { eager: false },
  )
  @JoinTable({
    name: "AlertNetworkDevice",
    inverseJoinColumn: {
      name: "networkDeviceId",
      referencedColumnName: "_id",
    },
    joinColumn: {
      name: "alertId",
      referencedColumnName: "_id",
    },
  })
  public networkDevices?: Array<NetworkDevice> = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: KubernetesCluster,
    title: "Kubernetes Clusters",
    description: "List of Kubernetes clusters affected by this alert.",
  })
  @ManyToMany(
    () => {
      return KubernetesCluster;
    },
    { eager: false },
  )
  @JoinTable({
    name: "AlertKubernetesCluster",
    inverseJoinColumn: {
      name: "kubernetesClusterId",
      referencedColumnName: "_id",
    },
    joinColumn: {
      name: "alertId",
      referencedColumnName: "_id",
    },
  })
  public kubernetesClusters?: Array<KubernetesCluster> = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: KubernetesResource,
    title: "Kubernetes Resources",
    description:
      "List of Kubernetes resources (pods, deployments, nodes, etc.) affected by this alert.",
  })
  @ManyToMany(
    () => {
      return KubernetesResource;
    },
    { eager: false },
  )
  @JoinTable({
    name: "AlertKubernetesResource",
    inverseJoinColumn: {
      name: "kubernetesResourceId",
      referencedColumnName: "_id",
    },
    joinColumn: {
      name: "alertId",
      referencedColumnName: "_id",
    },
  })
  public kubernetesResources?: Array<KubernetesResource> = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: KubernetesContainer,
    title: "Kubernetes Containers",
    description: "List of Kubernetes containers affected by this alert.",
  })
  @ManyToMany(
    () => {
      return KubernetesContainer;
    },
    { eager: false },
  )
  @JoinTable({
    name: "AlertKubernetesContainer",
    inverseJoinColumn: {
      name: "kubernetesContainerId",
      referencedColumnName: "_id",
    },
    joinColumn: {
      name: "alertId",
      referencedColumnName: "_id",
    },
  })
  public kubernetesContainers?: Array<KubernetesContainer> = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: DockerHost,
    title: "Docker Hosts",
    description: "List of Docker hosts affected by this alert.",
  })
  @ManyToMany(
    () => {
      return DockerHost;
    },
    { eager: false },
  )
  @JoinTable({
    name: "AlertDockerHost",
    inverseJoinColumn: {
      name: "dockerHostId",
      referencedColumnName: "_id",
    },
    joinColumn: {
      name: "alertId",
      referencedColumnName: "_id",
    },
  })
  public dockerHosts?: Array<DockerHost> = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: PodmanHost,
    title: "Podman Hosts",
    description: "List of Podman hosts affected by this alert.",
  })
  @ManyToMany(
    () => {
      return PodmanHost;
    },
    { eager: false },
  )
  @JoinTable({
    name: "AlertPodmanHost",
    inverseJoinColumn: {
      name: "podmanHostId",
      referencedColumnName: "_id",
    },
    joinColumn: {
      name: "alertId",
      referencedColumnName: "_id",
    },
  })
  public podmanHosts?: Array<PodmanHost> = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: ProxmoxCluster,
    title: "Proxmox Clusters",
    description: "List of Proxmox clusters affected by this alert.",
  })
  @ManyToMany(
    () => {
      return ProxmoxCluster;
    },
    { eager: false },
  )
  @JoinTable({
    name: "AlertProxmoxCluster",
    inverseJoinColumn: {
      name: "proxmoxClusterId",
      referencedColumnName: "_id",
    },
    joinColumn: {
      name: "alertId",
      referencedColumnName: "_id",
    },
  })
  public proxmoxClusters?: Array<ProxmoxCluster> = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: XcpNgPool,
    title: "XCP-ng Pools",
    description: "List of XCP-ng pools affected by this alert.",
  })
  @ManyToMany(
    () => {
      return XcpNgPool;
    },
    { eager: false },
  )
  @JoinTable({
    name: "AlertXcpNgPool",
    inverseJoinColumn: {
      name: "xcpNgPoolId",
      referencedColumnName: "_id",
    },
    joinColumn: {
      name: "alertId",
      referencedColumnName: "_id",
    },
  })
  public xcpNgPools?: Array<XcpNgPool> = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: OpenStackCloud,
    title: "OpenStack Clouds",
    description: "List of OpenStack clouds affected by this alert.",
  })
  @ManyToMany(
    () => {
      return OpenStackCloud;
    },
    { eager: false },
  )
  @JoinTable({
    name: "AlertOpenStackCloud",
    inverseJoinColumn: {
      name: "openStackCloudId",
      referencedColumnName: "_id",
    },
    joinColumn: {
      name: "alertId",
      referencedColumnName: "_id",
    },
  })
  public openStackClouds?: Array<OpenStackCloud> = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: VMwareVCenter,
    title: "vCenters",
    description: "List of vCenters affected by this alert.",
  })
  @ManyToMany(
    () => {
      return VMwareVCenter;
    },
    { eager: false },
  )
  @JoinTable({
    name: "AlertVMwareVCenter",
    inverseJoinColumn: {
      name: "vmwareVCenterId",
      referencedColumnName: "_id",
    },
    joinColumn: {
      name: "alertId",
      referencedColumnName: "_id",
    },
  })
  public vmwareVCenters?: Array<VMwareVCenter> = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: IoTFleet,
    title: "IoT Fleets",
    description: "List of IoT fleets affected by this alert.",
  })
  @ManyToMany(
    () => {
      return IoTFleet;
    },
    { eager: false },
  )
  @JoinTable({
    name: "AlertIoTFleet",
    inverseJoinColumn: {
      name: "iotFleetId",
      referencedColumnName: "_id",
    },
    joinColumn: {
      name: "alertId",
      referencedColumnName: "_id",
    },
  })
  public iotFleets?: Array<IoTFleet> = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: DockerSwarmCluster,
    title: "Docker Swarm Clusters",
    description: "List of Docker Swarm clusters affected by this alert.",
  })
  @ManyToMany(
    () => {
      return DockerSwarmCluster;
    },
    { eager: false },
  )
  @JoinTable({
    name: "AlertDockerSwarmCluster",
    inverseJoinColumn: {
      name: "dockerSwarmClusterId",
      referencedColumnName: "_id",
    },
    joinColumn: {
      name: "alertId",
      referencedColumnName: "_id",
    },
  })
  public dockerSwarmClusters?: Array<DockerSwarmCluster> = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: CephCluster,
    title: "Ceph Clusters",
    description: "List of Ceph clusters affected by this alert.",
  })
  @ManyToMany(
    () => {
      return CephCluster;
    },
    { eager: false },
  )
  @JoinTable({
    name: "AlertCephCluster",
    inverseJoinColumn: {
      name: "cephClusterId",
      referencedColumnName: "_id",
    },
    joinColumn: {
      name: "alertId",
      referencedColumnName: "_id",
    },
  })
  public cephClusters?: Array<CephCluster> = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: StorageArray,
    title: "Storage Arrays",
    description: "List of storage arrays affected by this alert.",
  })
  @ManyToMany(
    () => {
      return StorageArray;
    },
    { eager: false },
  )
  @JoinTable({
    name: "AlertStorageArray",
    inverseJoinColumn: {
      name: "storageArrayId",
      referencedColumnName: "_id",
    },
    joinColumn: {
      name: "alertId",
      referencedColumnName: "_id",
    },
  })
  public storageArrays?: Array<StorageArray> = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: CloudResource,
    title: "Cloud Resources",
    description: "List of cloud resources affected by this alert.",
  })
  @ManyToMany(
    () => {
      return CloudResource;
    },
    { eager: false },
  )
  @JoinTable({
    name: "AlertCloudResource",
    inverseJoinColumn: {
      name: "cloudResourceId",
      referencedColumnName: "_id",
    },
    joinColumn: {
      name: "alertId",
      referencedColumnName: "_id",
    },
  })
  public cloudResources?: Array<CloudResource> = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: DatabaseServer,
    title: "Databases",
    description: "List of databases affected by this alert.",
  })
  @ManyToMany(
    () => {
      return DatabaseServer;
    },
    { eager: false },
  )
  @JoinTable({
    name: "AlertDatabaseServer",
    inverseJoinColumn: {
      name: "databaseServerId",
      referencedColumnName: "_id",
    },
    joinColumn: {
      name: "alertId",
      referencedColumnName: "_id",
    },
  })
  public databaseServers?: Array<DatabaseServer> = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: DockerResource,
    title: "Docker Resources",
    description:
      "List of Docker resources (containers, images, networks, volumes) affected by this alert.",
  })
  @ManyToMany(
    () => {
      return DockerResource;
    },
    { eager: false },
  )
  @JoinTable({
    name: "AlertDockerResource",
    inverseJoinColumn: {
      name: "dockerResourceId",
      referencedColumnName: "_id",
    },
    joinColumn: {
      name: "alertId",
      referencedColumnName: "_id",
    },
  })
  public dockerResources?: Array<DockerResource> = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: PodmanResource,
    title: "Podman Resources",
    description:
      "List of Podman resources (containers, images, networks, volumes) affected by this alert.",
  })
  @ManyToMany(
    () => {
      return PodmanResource;
    },
    { eager: false },
  )
  @JoinTable({
    name: "AlertPodmanResource",
    inverseJoinColumn: {
      name: "podmanResourceId",
      referencedColumnName: "_id",
    },
    joinColumn: {
      name: "alertId",
      referencedColumnName: "_id",
    },
  })
  public podmanResources?: Array<PodmanResource> = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: Service,
    title: "Services",
    description: "List of services affected by this alert.",
  })
  @ManyToMany(
    () => {
      return Service;
    },
    { eager: false },
  )
  @JoinTable({
    name: "AlertService",
    inverseJoinColumn: {
      name: "serviceId",
      referencedColumnName: "_id",
    },
    joinColumn: {
      name: "alertId",
      referencedColumnName: "_id",
    },
  })
  public services?: Array<Service> = undefined;

  /*
   * The SLOs this alert is about. An SLO burn rate rule attaches its own SLO
   * when it raises the alert, which is what lets the alert name the objective
   * it was raised for and the SLO list the alerts it caused - before this, the
   * only link was an opaque seriesFingerprint. Same column ACL as `services`.
   */
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: ServiceLevelObjective,
    title: "Service Level Objectives",
    description:
      "List of Service Level Objectives (SLOs) affected by this alert.",
  })
  @ManyToMany(
    () => {
      return ServiceLevelObjective;
    },
    { eager: false },
  )
  @JoinTable({
    name: "AlertServiceLevelObjective",
    inverseJoinColumn: {
      name: "serviceLevelObjectiveId",
      referencedColumnName: "_id",
    },
    joinColumn: {
      name: "alertId",
      referencedColumnName: "_id",
    },
  })
  public serviceLevelObjectives?: Array<ServiceLevelObjective> = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: Label,
    title: "Labels",
    description: "Labels to group and filter by.",
    serverOwned: ServerOwned.Shared,
  })
  @ManyToMany(
    () => {
      return Label;
    },
    { eager: false },
  )
  @JoinTable({
    name: "AlertLabel",
    inverseJoinColumn: {
      name: "labelId",
      referencedColumnName: "_id",
    },
    joinColumn: {
      name: "alertId",
      referencedColumnName: "_id",
    },
  })
  public labels?: Array<Label> = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    manyToOneRelationColumn: "currentAlertStateId",
    type: TableColumnType.Entity,
    modelType: AlertState,
    title: "Current Alert State",
    description:
      "Current state of this alert. Is the alert acknowledged? or resolved?. This is related to Alert State",
  })
  @ManyToOne(
    () => {
      return AlertState;
    },
    {
      eager: false,
      nullable: true,
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "currentAlertStateId" })
  public currentAlertState?: AlertState = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    isDefaultValueColumn: true,
    canReadOnRelationQuery: true,
    title: "Current Alert State ID",
    description: "Current Alert State ID",
    example: "a1b2c3d4-e5f6-7890-abcd-ef1234567890",
    serverOwned: ServerOwned.AfterCreate,
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public currentAlertStateId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    manyToOneRelationColumn: "alertSeverityId",
    type: TableColumnType.Entity,
    modelType: AlertSeverity,
    title: "Alert Severity",
    description:
      "How severe is this alert. Is it critical? or a minor alert?. This is related to Alert Severity.",
  })
  @ManyToOne(
    () => {
      return AlertSeverity;
    },
    {
      eager: false,
      nullable: true,
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "alertSeverityId" })
  public alertSeverity?: AlertSeverity = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    title: "Alert Severity ID",
    description: "Alert Severity ID",
    example: "b2c3d4e5-f6a7-8901-bcde-f23456789012",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public alertSeverityId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "monitorStatusWhenThisAlertWasCreatedId",
    type: TableColumnType.Entity,
    modelType: MonitorStatus,
    title: "Monitor status when this alert was created",
    description: "Monitor status when this alert was created",
  })
  @ManyToOne(
    () => {
      return MonitorStatus;
    },
    {
      eager: false,
      nullable: true,
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "monitorStatusWhenThisAlertWasCreatedId" })
  public monitorStatusWhenThisAlertWasCreated?: MonitorStatus = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    title: "Monitor Status ID when this alert was created",
    description: "Monitor Status ID when this alert was created",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public monitorStatusWhenThisAlertWasCreatedId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    isDefaultValueColumn: false,
    required: false,
    type: TableColumnType.JSON,
    title: "Custom Fields",
    description: "Custom Fields on this resource.",
    serverOwned: ServerOwned.Shared,
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public customFields?: JSONObject = undefined;

  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "AI Investigation Decision",
    description:
      "Internal: the reason automatic AI investigation did not start when this record was created.",
  })
  @Column({ type: ColumnType.JSON, nullable: true })
  public aiInvestigationDecision?: InvestigationNotStartedReason = undefined;

  /*
   * While an investigation rule makes OneUptime AI wait before it
   * investigates this alert (issue #5074): when the wait ends. The alert is
   * investigated then if it is still open, and the column is cleared
   * whatever happens. Null for every other alert. The rule-wait job finds
   * the ones whose wait has ended through the partial index above
   * (Server/Utils/AI/SRE/InvestigationRuleWait).
   */
  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "AI Investigation Waits Until",
    description:
      "Internal: while an investigation rule makes OneUptime AI wait before it investigates this record, when the wait ends.",
  })
  @Column({ type: ColumnType.Date, nullable: true })
  public aiInvestigationWaitUntil?: Date = undefined;

  /*
   * While a grouping rule holds this alert back until enough matching alerts
   * are ongoing to open an episode (issue #5374): the rule and the group it
   * waits in, as one keyed hash (GroupingRuleEpisodeWait), so no title is
   * kept in it. Cleared when the rule opens the episode with it. Null for
   * every other alert. Read through the partial index above.
   */
  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Grouping Wait Key",
    description:
      "Internal: while a grouping rule waits for more matching alerts before it opens an episode, the rule and group this alert waits in.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public groupingWaitKey?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    computed: true,
    hideColumnInDocumentation: true,
    required: true,
    isDefaultValueColumn: true,
    title: "Are Owners Notified Of Alert Creation?",
    description: "Are owners notified of when this alert is created?",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public isOwnerNotifiedOfAlertCreation?: boolean = undefined;

  /*
   * While the owners' "Alert Created" notification is held for the alert's
   * owners (CreatedNotificationHold): when the hold began, as the alert was
   * written. Cleared when the hold is let go - every owner its create adds
   * is in - and when the Created job takes it. A hold nobody lets go,
   * because the process that made the alert stopped, ends by itself: the
   * job takes it once it is old enough. Null for every other alert.
   * Written by the create's hook - which is why it is computed: no
   * caller's create is refused for it - and by nobody else.
   */
  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    required: false,
    computed: true,
    hideColumnInDocumentation: true,
    type: TableColumnType.Date,
    title: "Created Notification Held At",
    description:
      "Internal: while the owners' Alert Created notification waits for every owner the alert's create adds, when it started waiting.",
  })
  @Column({ type: ColumnType.Date, nullable: true })
  public createdNotificationHeldAt?: Date = undefined;

  /*
   * When the alert's create started its on-call policies (#12323): set
   * once, by the step that pages them, in the write that claims them, before
   * any of them runs. A later run of its create's steps - the follow-up job
   * taking over from a server that stopped part-way (RecordCreatedFollowUp)
   * - finds it set, and pages only the policies no execution log for the
   * alert names yet: none runs twice for it. Null until then, for alerts
   * with no on-call policy to run, and for every alert from before it.
   * Written by that step and nobody else - computed: no caller's create is
   * refused for it.
   */
  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    required: false,
    computed: true,
    hideColumnInDocumentation: true,
    type: TableColumnType.Date,
    title: "On-Call Policies Started At",
    description:
      "Internal: when the alert's create started its on-call policies, so that no later run of its create's steps runs one of them again.",
  })
  @Column({ type: ColumnType.Date, nullable: true })
  public onCallPoliciesStartedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    type: TableColumnType.Markdown,
    required: false,
    isDefaultValueColumn: false,
    title: "Root Cause",
    description: "What is the root cause of this alert?",
    example:
      "Memory leak in the application caused by improper resource cleanup in the connection pool.",
  })
  @Column({
    type: ColumnType.Markdown,
    nullable: true,
  })
  public rootCause?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: false,
    required: false,
    type: TableColumnType.JSON,
    computed: true,
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
    unique: false,
  })
  public createdStateLog?: JSONObject = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.LongText,
    required: false,
    isDefaultValueColumn: false,
    title: "Created Criteria ID",
    description:
      "If this alert was created by a Probe, this is the ID of the criteria that created it.",
  })
  @Column({
    type: ColumnType.LongText,
    nullable: true,
  })
  public createdCriteriaId?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.LongText,
    required: false,
    isDefaultValueColumn: false,
    title: "Series Fingerprint",
    description:
      "For metric monitors with per-series alerting (e.g. grouped by host.name), this is a stable hash of the series label values so one alert is created per affected series.",
  })
  @Column({
    type: ColumnType.LongText,
    nullable: true,
  })
  public seriesFingerprint?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    isDefaultValueColumn: false,
    title: "Series Labels",
    description:
      "Attribute key/value pairs that identify the affected series (e.g. {host.name: prod-db-01}) when this alert was created from a per-series metric breach.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public seriesLabels?: JSONObject = undefined;

  /*
   * The series this alert stands for, when it stands for many: those an
   * evaluation found breaching past the alerts it opens for a criteria at
   * once (MonitorSeriesRollup, #12327). Each of them counts as having this
   * alert open, and the alert resolves once none of them breaches. Written
   * by OneUptime only.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    isDefaultValueColumn: false,
    title: "Rolled Up Series Fingerprints",
    description:
      "When this alert stands for many series of a grouped monitor - those an evaluation found breaching past the alerts it opens for a criteria at once - the fingerprints of those series. It resolves once none of them breaches.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public rolledUpSeriesFingerprints?: Array<string> = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    isDefaultValueColumn: false,
    computed: true,
    title: "Monitor Summary",
    description:
      "The monitor summary captured at the moment this alert was created - the same card the monitor page shows, frozen so it survives the monitor log being aged out.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public monitorSummary?: JSONObject = undefined;

  /*
   * Why the monitor opened this alert: the criteria that matched, each
   * filter's condition with what the check found, and a short excerpt of
   * the response around the match - redacted and bounded when it was
   * captured (Common/Types/Monitor/MonitorEvaluationDetails). Absent for
   * alerts opened by hand, and for those from before it was kept.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    isDefaultValueColumn: false,
    computed: true,
    title: "Evaluation Details",
    description:
      "Why the monitor opened this alert: the criteria and filters that matched, what the check found, and a redacted excerpt of the response.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public evaluationDetails?: JSONObject = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "createdByProbeId",
    type: TableColumnType.Entity,
    modelType: Probe,
    title: "Created By Probe",
    description:
      "If this alert was created by a Probe, this is the probe that created it.",
  })
  @ManyToOne(
    () => {
      return Probe;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "createdByProbeId" })
  public createdByProbe?: Probe = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Created By Probe ID",
    description:
      "If this alert was created by a Probe, this is the ID of the probe that created it.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public createdByProbeId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Is created automatically?",
    description:
      "Is this alert created by OneUptime Probe or Workers automatically (and not created manually by a user)?",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    default: false,
  })
  public isCreatedAutomatically?: boolean = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Markdown,
    title: "Remediation Notes",
    description: "Notes on how to remediate this alert. This is in markdown.",
    example:
      "1. Restart the affected service\\n2. Clear the connection pool\\n3. Monitor memory usage for the next 30 minutes",
  })
  @Column({
    nullable: true,
    type: ColumnType.Markdown,
  })
  public remediationNotes?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    isDefaultValueColumn: false,
    required: false,
    type: TableColumnType.JSON,
    title: "Telemetry Query",
    description: "Telemetry query for this alert",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public telemetryQuery?: TelemetryQuery = undefined;

  /*
   * The alert's number in its project: taken from the project's counter on
   * every create (AlertService.onBeforeCreate), so nobody may give a new alert
   * one (#8907), as for an incident's.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [],
  })
  @Index()
  @TableColumn({
    isDefaultValueColumn: false,
    required: false,
    type: TableColumnType.Number,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Alert Number",
    description: "Alert Number",
    example: 42,
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public alertNumber?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: false,
    required: false,
    type: TableColumnType.ShortText,
    title: "Alert Number With Prefix",
    description: "Alert number with prefix (e.g., 'ALT-42' or '#42')",
    computed: true,
    canReadOnRelationQuery: true,
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public alertNumberWithPrefix?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: false,
    required: false,
    type: TableColumnType.JSON,
    title: "Post Updates To Workspace Channel Name",
    description: "Post Updates To Workspace Channel Name",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public postUpdatesToWorkspaceChannels?: Array<NotificationRuleWorkspaceChannel> =
    undefined;

  /*
   * The episode this alert is in: the latest one it is still a member of, or
   * none. Membership is the AlertEpisodeMember rows, and this only mirrors
   * them - AlertEpisodeMemberService points it at an episode the alert joins
   * and, when the alert leaves one, at the latest episode it is still in.
   * Written any other way it names an episode the alert is not a member of:
   * the episode's overview lists the alert while its members do not, and an
   * alert created with it set is never grouped, so no member row is ever
   * made for it. So nobody may write it, under either name: an alert joins
   * or leaves an episode through the episode's members. AlertService refuses
   * the writes that skip column permissions too (EpisodeMembershipReference).
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "alertEpisodeId",
    type: TableColumnType.Entity,
    modelType: AlertEpisode,
    title: "Alert Episode",
    description:
      "The latest episode this alert is a member of, if any. Read-only: set by OneUptime when the alert is added to or removed from an episode's members (Alert Episode Member).",
  })
  @ManyToOne(
    () => {
      return AlertEpisode;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "alertEpisodeId" })
  public alertEpisode?: AlertEpisode = undefined;

  // Read-only, like the relation above: see there.
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    title: "Alert Episode ID",
    description:
      "The ID of the latest episode this alert is a member of, if any. Read-only: set by OneUptime when the alert is added to or removed from an episode's members (Alert Episode Member).",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public alertEpisodeId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @Index()
  @TableColumn({
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Is Private?",
    description:
      "If true, this alert is only visible to its owners (users in 'owner users' and members of 'owner teams'), Project Admins, and Project Owners.",
    defaultValue: false,
    serverOwned: ServerOwned.Shared,
  })
  @Column({
    type: ColumnType.Boolean,
    default: false,
    nullable: true,
  })
  public isPrivate?: boolean = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.CreateAlert,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.EditAlert,
    ],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Send Reminders?",
    description:
      "Should reminder notifications be sent to owners while this alert is still open? Reminders are sent based on the reminder rules configured for this project.",
    defaultValue: true,
  })
  @Column({
    type: ColumnType.Boolean,
    default: true,
    nullable: true,
  })
  public enableReminders?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [],
  })
  @Index()
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    required: false,
    isDefaultValueColumn: false,
    title: "Next Reminder Notification At",
    description:
      "When will the next reminder notification be sent to owners of this alert? This is set automatically based on the reminder rules configured for this project.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public nextReminderNotificationAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [],
  })
  @TableColumn({
    volatile: true,
    type: TableColumnType.Number,
    required: false,
    isDefaultValueColumn: false,
    title: "Reminder Notifications Sent Count",
    description:
      "How many reminder notifications have been sent to owners of this alert so far.",
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public reminderNotificationSentCount?: number = undefined;

  /*
   * When OneUptime checks the project's alert incident rules for this alert
   * again: set while the rule that matched it waits for the alert to stay
   * unresolved before declaring an incident from it ("Declare After",
   * AlertIncidentRule.declareAfterInMinutes), cleared once the check has
   * run. Workers/Jobs/AlertIncidentRules/DeclareIncidentsWhenWaitIsUp reads
   * the alerts whose time has come (AlertIncidentRuleEngineService).
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.AlertAdmin,
      Permission.AlertMember,
      Permission.AlertViewer,
      Permission.ReadAlert,
    ],
    update: [],
  })
  @Index()
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    required: false,
    isDefaultValueColumn: false,
    title: "Next Incident Rule Check At",
    description:
      "When OneUptime next checks whether an incident should be declared from this alert: set while an alert incident rule that matched it waits for the alert to stay unresolved, and empty otherwise. Set by OneUptime; it cannot be written.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public nextIncidentRuleCheckAt?: Date = undefined;
}
