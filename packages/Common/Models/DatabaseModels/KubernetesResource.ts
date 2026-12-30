import KubernetesCluster from "./KubernetesCluster";
import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";

/*
 * ------------------------------------------------------------------
 *                         KubernetesResource
 * ------------------------------------------------------------------
 *
 * Inventory snapshot of a single Kubernetes object (Pod, Node,
 * Deployment, ...) in a single cluster. Populated by the OTel logs
 * ingest path from the k8sobjects receiver snapshot stream
 * (kubernetes-agent pulls every 5 min by default).
 *
 * The overview page reads aggregates from this table instead of
 * groupBy-ing over 24h of ClickHouse metric/log data.
 *
 * Rows are upserted per snapshot and hard-deleted once lastSeenAt
 * falls behind "now - 15min" for clusters that remain connected.
 *
 * Writes go through KubernetesResourceService under isRoot; users
 * never create/update/delete rows directly.
 *
 * ------------------------------------------------------------------
 */

/*
 * A bigint column read as a number: Postgres hands a bigint back as a
 * string, so a value past 2 GiB never overflows on the way in.
 */

const READ_PERMISSIONS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.Viewer,
  Permission.SettingsAdmin,
  Permission.SettingsMember,
  Permission.SettingsViewer,
  Permission.ReadKubernetesCluster,
];

@TenantColumn("projectId")
@TableAccessControl({
  create: [],
  read: READ_PERMISSIONS,
  update: [],
  delete: [],
})
@CrudApiEndpoint(new Route("/kubernetes-resource"))
@TableMetadata({
  tableName: "KubernetesResource",
  singularName: "Kubernetes Resource",
  pluralName: "Kubernetes Resources",
  icon: IconProp.Cube,
  tableDescription:
    "Snapshot of a Kubernetes object (pod, node, deployment, etc.) as last reported by the kubernetes-agent. Populated by the telemetry ingest pipeline; not user-editable.",
})
/*
 * What needs attention in a cluster (healthSeverity set): what its Overview
 * reads every time it refreshes. Partial, so it holds the few objects that
 * need someone rather than the whole inventory; "deletedAt" IS NULL as the
 * read always carries it. Built online in its own migration (OnlineDdl).
 */
export default class KubernetesResource extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to Project this resource belongs to.",
  })
  public project?: Project = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of the Project this resource belongs to.",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "kubernetesClusterId",
    type: TableColumnType.Entity,
    modelType: KubernetesCluster,
    title: "Kubernetes Cluster",
    description: "Cluster this resource lives in.",
  })
  public kubernetesCluster?: KubernetesCluster = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Kubernetes Cluster ID",
    description: "ID of the Kubernetes Cluster this resource lives in.",
  })
  public kubernetesClusterId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Kind",
    description:
      "Kubernetes resource kind in singular PascalCase (e.g. Pod, Node, Deployment).",
  })
  public kind?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Namespace Key",
    description:
      "Kubernetes namespace, or empty string for cluster-scoped resources. Kept non-null so the upsert unique index works.",
  })
  public namespaceKey?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
    title: "Name",
    description:
      "Kubernetes resource name (metadata.name). Kubernetes allows DNS-subdomain names up to 253 characters, so this is a 500-char column rather than the usual 100.",
  })
  public name?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "UID",
    description: "Kubernetes metadata.uid — stable identity across restarts.",
  })
  public uid?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Phase",
    description:
      "Pod.status.phase (Running / Pending / Failed / Succeeded / Unknown). Null for non-Pod kinds.",
  })
  public phase?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Boolean,
    canReadOnRelationQuery: true,
    title: "Is Ready",
    description:
      "True if Node.status.conditions[type=Ready].status == True. Null for non-Node kinds.",
  })
  public isReady?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Boolean,
    canReadOnRelationQuery: true,
    title: "Has Memory Pressure",
    description: "Node MemoryPressure condition. Null for non-Node kinds.",
  })
  public hasMemoryPressure?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Boolean,
    canReadOnRelationQuery: true,
    title: "Has Disk Pressure",
    description: "Node DiskPressure condition. Null for non-Node kinds.",
  })
  public hasDiskPressure?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Boolean,
    canReadOnRelationQuery: true,
    title: "Has PID Pressure",
    description: "Node PIDPressure condition. Null for non-Node kinds.",
  })
  public hasPidPressure?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Labels",
    description: "Kubernetes metadata.labels.",
  })
  public labels?: JSONObject = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Annotations",
    description:
      "Kubernetes metadata.annotations, except kubectl.kubernetes.io/last-applied-configuration (a second copy of the whole manifest) and any value longer than 4,096 characters.",
  })
  public annotations?: JSONObject = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Owner References",
    description: "Kubernetes metadata.ownerReferences array.",
  })
  public ownerReferences?: JSONObject = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Spec",
    description: "Kubernetes spec block, verbatim from the last snapshot.",
  })
  public spec?: JSONObject = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    canReadOnRelationQuery: true,
    title: "Container Count",
    description:
      "For Pods: count of entries in spec.containers, cached so the overview page can SUM it without scanning JSONB. Null for non-Pod kinds.",
  })
  public containerCount?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Status",
    description: "Kubernetes status block, verbatim from the last snapshot.",
  })
  public status?: JSONObject = undefined;

  /*
   * What the last snapshot said of the object, as two hashes: what it
   * declares (labels, annotations, owners and spec) and its status. A
   * snapshot that says the same again leaves those columns as they are
   * instead of writing them again - the agent sends every object every five
   * minutes, and nearly all of them say the same each time (#12344). Server
   * only.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Spec Fingerprint",
    description:
      "A hash of the labels, annotations, owner references and spec of the object's last snapshot. Used by OneUptime only.",
  })
  public specFingerprint?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Status Fingerprint",
    description:
      "A hash of the status of the object's last snapshot. Used by OneUptime only.",
  })
  public statusFingerprint?: string = undefined;

  /*
   * When the object appeared in the inventory, or what it declares last
   * changed: a snapshot moves it only when the spec fingerprint changed, so
   * the cluster can tell an inventory that changed from one that was only
   * seen again (KubernetesCluster.inventoryChangedAt). Server only.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Spec Changed At",
    description:
      "When the object first appeared, or its labels, annotations, owner references or spec last changed. Used by OneUptime only.",
    isDefaultValueColumn: true,
  })
  public specChangedAt?: Date = undefined;

  /*
   * Which version of the object the row holds (metadata.resourceVersion),
   * and when its last snapshot was written in full - its Log row, and every
   * column here. A snapshot of the same version, less than about an hour
   * after that, writes only that the object was seen and its verdict then,
   * and no Log row (#12488). Server only.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Resource Version",
    description:
      "The object's metadata.resourceVersion in the snapshot last written in full. Used by OneUptime only.",
  })
  public resourceVersion?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Snapshot Written At",
    description:
      "When the object's last snapshot was written in full, with its log record. Used by OneUptime only.",
  })
  public snapshotWrittenAt?: Date = undefined;

  /*
   * How often the agent sends the object when it does not change, in
   * minutes, when it says so: a watched kind's hourly resync
   * (Common/Types/Kubernetes/KubernetesObjectRefresh). The stale sweep keeps
   * the row three of these. Null: every pull, and the sweep's own
   * threshold. Server only.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Refresh Interval (Minutes)",
    description:
      "How often, in minutes, the agent sends this object when it does not change, when the agent says so. Used by OneUptime only.",
  })
  public refreshIntervalMinutes?: number = undefined;

  /*
   * The object's verdict when it was last seen, by
   * Common/Types/Kubernetes/KubernetesHealth: what the Overview's Needs
   * attention reads, and lists can sort by. Written by ingest only.
   */
  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Health Severity",
    description:
      "Whether the object needed attention when last seen: critical or warning, empty when it did not.",
  })
  public healthSeverity?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
    title: "Controller Deployment Name",
    description:
      "For Pod kinds: the Deployment that ultimately owns this Pod (one hop above the ReplicaSet). Populated from `resource.k8s.deployment.name` on the metric stream so the Deployments list view can SUM by this column without inventorying ReplicaSets. Null for non-Pod kinds and for Pods not owned by a Deployment.",
  })
  public controllerDeploymentName?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Controller CronJob Name",
    description:
      "For Pod kinds: the CronJob that ultimately owns this Pod (one hop above the Job). Populated from `resource.k8s.cronjob.name` on the metric stream. Null for non-Pod kinds and Pods not owned by a CronJob.",
  })
  public controllerCronJobName?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    canReadOnRelationQuery: true,
    title: "Latest CPU Percent",
    description:
      "Most recent CPU utilization percent for this resource (Pod or Node). Stored as decimal so sub-percent precision survives the round trip. Can exceed 100 when the resource consumes more than one core. Null until the first metric arrives.",
  })
  public latestCpuPercent?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.BigPositiveNumber,
    canReadOnRelationQuery: true,
    title: "Latest Memory Bytes",
    description:
      "Most recent memory usage (bytes) for this resource (Pod or Node). Stored as bigint so values past 2 GiB don't overflow. Same lifecycle as latestCpuPercent.",
  })
  public latestMemoryBytes?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    canReadOnRelationQuery: true,
    title: "Latest Memory Percent",
    description:
      "Most recent memory usage as a percent of the resource's node allocatable memory (Pod or Node). Stored as decimal — mirrors latestCpuPercent — so the workload/namespace list views can SUM a per-pod percentage. Null until the first metric arrives or while the node's allocatable memory is still unknown.",
  })
  public latestMemoryPercent?: number = undefined;

  /*
   * A persistent volume claim's usage, as the kubelet measured its volume
   * the last time a running pod mounted it (the kubeletstats receiver's
   * k8s.volume.* series, which the kubernetes-agent names by claim), and a
   * node's root filesystem (k8s.node.filesystem.*): the disk the kubelet
   * evicts pods by. Used is capacity minus available. Mirrored by
   * OtelMetricsIngestService, like latestCpuPercent; null on every other
   * kind and until the first point. KubernetesStorageHealth reads them.
   */
  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.BigPositiveNumber,
    canReadOnRelationQuery: true,
    title: "Latest Volume Capacity Bytes",
    description:
      "For PersistentVolumeClaim kinds: the size of the claim's filesystem, in bytes, as the kubelet last measured it (k8s.volume.capacity). Null until a running pod has mounted the claim and the kubernetes-agent reported it. For Node kinds: the size of the node's root filesystem (k8s.node.filesystem.capacity).",
  })
  public latestVolumeCapacityBytes?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.BigPositiveNumber,
    canReadOnRelationQuery: true,
    title: "Latest Volume Available Bytes",
    description:
      "For PersistentVolumeClaim kinds: the bytes still free to write on the claim's filesystem, as the kubelet last measured them (k8s.volume.available). For Node kinds: on the node's root filesystem (k8s.node.filesystem.available). Used is capacity minus this.",
  })
  public latestVolumeAvailableBytes?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.BigPositiveNumber,
    canReadOnRelationQuery: true,
    title: "Latest Volume Inodes",
    description:
      "For PersistentVolumeClaim kinds: the inodes (files and directories) the claim's filesystem can hold, as the kubelet last measured it (k8s.volume.inodes). Null for a volume that reports none.",
  })
  public latestVolumeInodes?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.BigPositiveNumber,
    canReadOnRelationQuery: true,
    title: "Latest Volume Free Inodes",
    description:
      "For PersistentVolumeClaim kinds: the inodes still free on the claim's filesystem (k8s.volume.inodes.free). A filesystem with free bytes but no free inodes can no longer create a file.",
  })
  public latestVolumeInodesFree?: number = undefined;

  /*
   * When the disk reading above was taken: a claim's last reading stays on
   * its row once no pod mounts it, and a node's metricsUpdatedAt moves with
   * its CPU and memory too. Only a fresh reading flags a disk as nearly
   * full (KubernetesStorageHealth).
   */
  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    canReadOnRelationQuery: true,
    title: "Latest Volume Measured At",
    description:
      "For PersistentVolumeClaim and Node kinds: when the kubelet last measured the claim's or the node's disk, as the latest volume and filesystem columns hold it. Null until the first reading.",
  })
  public latestVolumeMeasuredAt?: Date = undefined;

  /*
   * How fast a claim is filling: its used bytes at an earlier reading, a
   * half hour to six hours before the latest, and when. Ingest moves it
   * forward as the claim reports (bulkUpdateLatestVolumeStats).
   */
  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.BigPositiveNumber,
    canReadOnRelationQuery: true,
    title: "Latest Volume Used Baseline Bytes",
    description:
      "For PersistentVolumeClaim kinds: the bytes used on the claim's filesystem at an earlier reading, a half hour to six hours before the latest. How fast the claim is filling is the growth since then.",
  })
  public latestVolumeUsedBaselineBytes?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    canReadOnRelationQuery: true,
    title: "Latest Volume Used Baseline At",
    description:
      "For PersistentVolumeClaim kinds: when the baseline reading of the claim's used bytes was taken.",
  })
  public latestVolumeUsedBaselineAt?: Date = undefined;

  /*
   * A node's image filesystem - where its container images and the files
   * containers write live, the kubelet's imagefs - when it is a disk of its
   * own; null when it is the root filesystem above. The kubelet reports it
   * as each container's root filesystem (container.filesystem.*).
   */
  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.BigPositiveNumber,
    canReadOnRelationQuery: true,
    title: "Latest Image Filesystem Capacity Bytes",
    description:
      "For Node kinds: the size of the node's image filesystem, where container images and the files containers write live, when it is a disk of its own (container.filesystem.capacity). Null when it is the node's root filesystem.",
  })
  public latestImageFsCapacityBytes?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.BigPositiveNumber,
    canReadOnRelationQuery: true,
    title: "Latest Image Filesystem Available Bytes",
    description:
      "For Node kinds: the bytes still free to write on the node's image filesystem, when it is a disk of its own (container.filesystem.available).",
  })
  public latestImageFsAvailableBytes?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    canReadOnRelationQuery: true,
    title: "Metrics Updated At",
    description:
      "Observed timestamp of the latest metric point mirrored onto this row: CPU and memory for Pods and Nodes, volume usage for PersistentVolumeClaims. Acts as the monotonic guard for metric updates and the cutoff for staleness rendering.",
  })
  public metricsUpdatedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Date,
    canReadOnRelationQuery: true,
    title: "Last Seen At",
    description:
      "Agent-observed timestamp of the most recent snapshot for this resource. Also acts as the monotonic guard for upserts.",
  })
  public lastSeenAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    canReadOnRelationQuery: true,
    title: "Resource Creation Timestamp",
    description: "Kubernetes metadata.creationTimestamp of this object.",
  })
  public resourceCreationTimestamp?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Created By User",
    description:
      "Not user-facing; ingest writes as isRoot so this stays null in practice.",
  })
  public createdByUser?: User = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created By User ID",
    description: "ID of the user who created this row.",
  })
  public createdByUserId?: ObjectID = undefined;
}
