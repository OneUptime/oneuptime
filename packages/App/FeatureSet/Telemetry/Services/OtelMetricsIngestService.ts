import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import { parseBooleanEnvVar } from "Common/Server/Utils/EnvParse";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import SpanUtil from "Common/Server/Utils/Telemetry/SpanUtil";
import {
  PRODUCT_ANALYTICS_DERIVED_METRIC_PREFIX,
  isProductAnalyticsDerivedMetricName,
} from "Common/Types/Rum/ProductAnalyticsEvents";
import {
  KUBERNETES_COST_METRIC_NAME_PREFIX,
  isKubernetesCostMetricName,
} from "Common/Types/Kubernetes/KubernetesCostMetrics";
import { TelemetryBatch } from "Common/Server/Utils/PatternWorkScope";
import {
  OtelAggregationTemporality,
  TelemetryServiceMetadata,
  getScalarEntityKeyColumns,
} from "Common/Server/Services/OpenTelemetryIngestService";
import { ResourceEntityRef } from "Common/Server/Utils/Telemetry/TelemetryEntity";
import { EventLoopBudget } from "Common/Server/Utils/EventLoop";
import OtelPayloadDecoder from "../Utils/OtelPayloadDecoder";
import BadRequestException from "Common/Types/Exception/BadRequestException";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import Response from "Common/Server/Utils/Response";
import { QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS } from "Common/Server/Infrastructure/QueueUnavailable";
import {
  AggregationTemporality,
  MetricPointType,
} from "Common/Models/AnalyticsModels/Metric";
import Dictionary from "Common/Types/Dictionary";
import ObjectID from "Common/Types/ObjectID";
import { RumTelemetrySignal } from "Common/Types/Rum/RumTelemetrySignal";
import TelemetryUtil, {
  AttributeType,
} from "Common/Server/Utils/Telemetry/Telemetry";
import { JSONArray, JSONObject, JSONValue } from "Common/Types/JSON";
import logger, {
  getLogAttributesFromRequest,
  type RequestLike,
} from "Common/Server/Utils/Logger";
import CaptureSpan from "Common/Server/Utils/Telemetry/CaptureSpan";
import MetricType from "Common/Models/DatabaseModels/MetricType";
import { mergeOwnValues, readOwnValue } from "Common/Utils/LookupTable";
import MetricCatalog from "../Utils/MetricCatalog";
import IngestSnapshotThrottle, {
  SnapshotThrottleSelection,
} from "../Utils/IngestSnapshotThrottle";
import MetricsQueueService from "./Queue/MetricsQueueService";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import { DiscoveredResourceKinds } from "Common/Server/Utils/Telemetry/DiscoveredResourceIdCache";
import { ProbeReadAgentDataBatch } from "Common/Server/Utils/Telemetry/ProbeReadAgentData";
import { ResourceHeartbeatResult } from "Common/Server/Utils/Telemetry/ResourceHeartbeat";
import ActiveTelemetryProjects from "Common/Server/Utils/Telemetry/ActiveTelemetryProjects";
import AnalyticsTableName from "Common/Types/AnalyticsDatabase/AnalyticsTableName";
import TelemetryUsageIngestTracker from "Common/Server/Utils/TelemetryUsage/TelemetryUsageIngestTracker";
import TelemetryIngestionBudgetBatchMeter from "Common/Server/Utils/Telemetry/TelemetryIngestionBudgetBatchMeter";
import OtelIngestBaseService, {
  DatabaseServerResourceResolution,
} from "./OtelIngestBaseService";
import DatabaseCallEntityKeyResolver, {
  DatabaseCallerSource,
} from "./DatabaseCallEntityKeys";
import MessagingEntityKeyResolver from "./MessagingEntityKeys";
import CloudMonitoredResourceCollector from "./CloudMonitoredResources";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import { TELEMETRY_METRIC_FLUSH_BATCH_SIZE } from "../Config";
import { loadProjectConfigOrNone } from "../Utils/ProjectConfigLoad";
import MetricPipelineRuleService, {
  MetricRulesForProject,
} from "./MetricPipelineRuleService";
import OneUptimeDate, { ExactUnixNano } from "Common/Types/Date";
import { resolveTelemetryRetentionInDays } from "Common/Types/Telemetry/TelemetryRetentionConfig";
import {
  IngestionStamp,
  getIngestionStamp,
  getRetentionDateDb,
} from "Common/Server/Utils/Telemetry/IngestionTimestamp";
import MetricService from "Common/Server/Services/MetricService";
import Text from "Common/Types/Text";
import KubernetesResourceService, {
  KubernetesImageFsReading,
  ResourceLatestMetric,
  ResourceLatestNodeFilesystem,
  ResourceLatestVolumeStats,
} from "Common/Server/Services/KubernetesResourceService";
import { isSeparateKubernetesImageFs } from "Common/Types/Kubernetes/KubernetesStorageHealth";
import KubernetesEphemeralVolumeClaims from "Common/Server/Utils/Telemetry/KubernetesEphemeralVolumeClaims";
import { fileKubernetesPodVolumeUnderReceiverNames } from "Common/Server/Utils/Telemetry/KubernetesPodVolumeNames";
import { fileDockerSwarmTaskLabelsUnderSwarmNames } from "Common/Server/Utils/Telemetry/DockerSwarmTaskLabelNames";
import KubernetesContainerService, {
  ContainerLatestMetric,
} from "Common/Server/Services/KubernetesContainerService";
import DockerResourceService, {
  ParsedDockerContainer,
} from "Common/Server/Services/DockerResourceService";
import PodmanResourceService, {
  ParsedPodmanContainer,
} from "Common/Server/Services/PodmanResourceService";
import {
  CONTAINER_CLASSIFIER_LABEL_KEYS,
  CONTAINER_LABEL_RESOURCE_ATTRIBUTE_PREFIX,
} from "Common/Types/DatabaseServer/DatabaseContainerClassifier";
import DockerSwarmResourceService, {
  DockerSwarmResourceLatestMetric,
} from "Common/Server/Services/DockerSwarmResourceService";
import CloudResourceInstanceService from "Common/Server/Services/CloudResourceInstanceService";
import { resolveCloudInstanceName } from "Common/Utils/Telemetry/CloudInstanceIdentity";
import ProxmoxResourceService, {
  ParsedProxmoxResource,
  ProxmoxResourceLatestMetric,
} from "Common/Server/Services/ProxmoxResourceService";
import CephResourceService, {
  ParsedCephResource,
  CephResourceLatestMetric,
} from "Common/Server/Services/CephResourceService";
import ProxmoxClusterService from "Common/Server/Services/ProxmoxClusterService";
import OpenStackCloudService from "Common/Server/Services/OpenStackCloudService";
import OpenStackEventRecorder from "Common/Server/Utils/OpenStack/OpenStackEventRecorder";
import OpenStackResourceService, {
  OpenStackInventorySummary,
  ParsedOpenStackResource,
} from "Common/Server/Services/OpenStackResourceService";
import {
  OpenStackOptionalServiceScrape,
  OpenStackResourceBufferEntry,
  bufferOpenStackOptionalServiceScrape,
  bufferOpenStackSnapshotMetric,
  finishOpenStackBatch,
  getOpenStackHostsToReconcile,
  getOpenStackHostsWithPartReadings,
  getOpenStackRoutersWithoutAgents,
  hasOpenStackContainerClusterProjectToJoin,
  isOpenStackDatapointKept,
  isOpenStackOptionalServiceScrapeDatapoint,
  isOpenStackSnapshotDatapoint,
} from "Common/Server/Utils/Telemetry/OpenStackSnapshotScan";
import OpenStackInstanceMetricsIngest from "Common/Server/Utils/Telemetry/OpenStackInstanceMetricsIngest";
import OpenStackSummaryMode, {
  OpenStackSummaryChoice,
} from "Common/Server/Utils/Telemetry/OpenStackSummaryMode";
import VMwareResourceService, {
  ParsedVMwareResource,
  VMwareResourceLatestMetric,
  VMwareResourceSwapRateReading,
} from "Common/Server/Services/VMwareResourceService";
import VMwareVCenterService from "Common/Server/Services/VMwareVCenterService";
import CephClusterService from "Common/Server/Services/CephClusterService";
import StorageArrayService from "Common/Server/Services/StorageArrayService";
import XcpNgPoolService from "Common/Server/Services/XcpNgPoolService";
import XcpNgResourceService, {
  XcpNgInventorySummary,
} from "Common/Server/Services/XcpNgResourceService";
import {
  ParsedXcpNgResource,
  XcpNgPoolResourceBuffer,
  XcpNgPoolSnapshotBufferEntry,
  bufferXcpNgSnapshotMetric,
  getXcpNgResourceRows,
  isXcpNgSnapshotMetric,
} from "Common/Server/Utils/Telemetry/XcpNgSnapshotScan";
import XcpNgSeriesIngest from "Common/Server/Utils/Telemetry/XcpNgSeriesIngest";
import StorageArrayResourceService, {
  ParsedStorageArrayResource,
} from "Common/Server/Services/StorageArrayResourceService";
import {
  StorageArrayResourceBufferEntry,
  StorageArraySnapshotBufferEntry,
  StorageArraySnapshotDerivedExtras,
  bufferStorageArraySnapshotMetric,
  deriveStorageArrayCountsByKind,
  deriveStorageArraySnapshotExtras,
  getVolumeConnectionCounts,
  getStorageArrayResourceRows,
  isStorageArraySnapshotMetric,
  resolveStorageArraySystem,
} from "Common/Server/Utils/Telemetry/StorageArraySnapshotScan";
import IoTDeviceService, {
  ParsedIoTDevice,
  IoTDeviceLatestMetric,
} from "Common/Server/Services/IoTDeviceService";
import IoTFleetService from "Common/Server/Services/IoTFleetService";
import HostService from "Common/Server/Services/HostService";
import LabelService from "Common/Server/Services/LabelService";
import Host from "Common/Models/DatabaseModels/Host";
import { extractOneuptimeLabelNames } from "Common/Server/Utils/Telemetry/OneuptimeLabel";
import { HEARTBEAT_MAX_BACKDATE_MS } from "Common/Utils/Telemetry/HeartbeatAvailability";
import { normalizeHostIpAddresses } from "Common/Utils/Telemetry/HostIpAddresses";
import DatabaseServerService from "Common/Server/Services/DatabaseServerService";
import {
  DatabaseEngineReadingAccumulators,
  accumulateDatabaseEngineReadings,
  finishDatabaseEngineReadings,
  getDatabaseEngineReadingsInstanceFromAttributes,
} from "Common/Server/Utils/Telemetry/DatabaseEngineReadingsScan";
import {
  HostReadings,
  hasHostReadings,
  mergeHostReadings,
  scanHostReadings,
  toHostReadingColumns,
} from "Common/Server/Utils/Telemetry/HostReadingsScan";
import {
  PVE_SNAPSHOT_METRIC_NAMES,
  CEPH_SNAPSHOT_METRIC_NAMES,
  ProxmoxResourceBufferEntry,
  ProxmoxClusterSnapshotBufferEntry,
  ProxmoxClusterSnapshotExtras,
  CephResourceBufferEntry,
  CephClusterSnapshotBufferEntry,
  CephClusterSnapshotExtras,
  bufferProxmoxSnapshotMetric,
  bufferCephSnapshotMetric,
  computeProxmoxGuestBackedUp,
  deriveProxmoxClusterSnapshotExtras,
  deriveCephClusterSnapshotExtras,
  proxmoxClusterCountsFromInventory,
} from "Common/Server/Utils/Telemetry/ProxmoxCephSnapshotScan";
import {
  appendProxmoxSiblingReportsInPlace,
  isProxmoxNativePushResource,
  isProxmoxSiblingReportScope,
  normalizeProxmoxNativePushInPlace,
  readProxmoxNativeNodeStatus,
} from "Common/Server/Utils/Telemetry/ProxmoxNativePush";
import {
  PROXMOX_NODE_SILENCE_MS,
  ProxmoxRosterNode,
  ProxmoxSilentNodeDecision,
  ProxmoxSilentNodeReport,
  isProxmoxSilentNodeDetectionEnabled,
  recordProxmoxNodePushAndFindSilentNodes,
} from "Common/Server/Utils/Telemetry/ProxmoxNativeNodeLiveness";
import GlobalCache from "Common/Server/Infrastructure/GlobalCache";
import crypto from "crypto";
import {
  VMWARE_SNAPSHOT_METRIC_NAMES,
  VMwareResourceBufferEntry,
  VMwareVCenterSnapshotBufferEntry,
  VMwareVCenterSnapshotExtras,
  bufferVMwareSnapshotMetric,
  computeVMwareIsPoweredOn,
  deriveVMwareResourceLatestMetric,
  deriveVMwareVCenterSnapshotExtras,
  toVMwareResourceAttributeMap,
} from "Common/Server/Utils/Telemetry/VMwareSnapshotScan";
import VMwareSwapRateMetrics, {
  VMwareSwapRatePoint,
  VMwareSwapRateRowContext,
} from "Common/Server/Utils/Telemetry/VMwareSwapRateMetrics";
import {
  VMWARE_SWAP_RATE_METRIC_NAME_PREFIX,
  isVMwareSwapRateMetricName,
} from "Common/Types/VMware/VMwareSwapRates";
import {
  IOT_SNAPSHOT_METRIC_NAMES,
  IoTDeviceBufferEntry,
  IoTFleetSnapshotBufferEntry,
  IoTFleetSnapshotExtras,
  bufferIoTSnapshotMetric,
  deriveIoTFleetSnapshotExtras,
} from "Common/Server/Utils/Telemetry/IoTSnapshotScan";
import TelemetryFanInWriter, {
  FanInSubmitResult,
  pushObservedAck,
} from "Common/Server/Utils/Telemetry/TelemetryFanInWriter";
import SessionReplayBudgetMetricTypeUtil, {
  SESSION_REPLAY_METRIC_NAME_PREFIX,
} from "Common/Utils/SessionReplay/SessionReplayBudgetMetricType";
import TelemetryIngestionBudgetMetricTypeUtil, {
  TELEMETRY_INGESTION_BUDGET_METRIC_NAME_PREFIX,
} from "Common/Utils/Telemetry/TelemetryIngestionBudgetMetricType";
import ContainerStatsPercentUnit from "Common/Utils/Metrics/ContainerStatsPercentUnit";
import StorageArrayMetricUnitUtil from "Common/Types/StorageArray/StorageArrayMetricUnitUtil";
import TelemetryUsageMetricTypeUtil, {
  TELEMETRY_USAGE_METRIC_NAME_PREFIX,
} from "Common/Utils/Telemetry/TelemetryUsageMetricType";
import TelemetryIngestAttribution from "Common/Server/Utils/Telemetry/TelemetryIngestAttribution";
import { countOtlpMetricPoints } from "Common/Utils/Telemetry/OtlpRecordCount";
import { CloudAppTelemetrySignal } from "Common/Types/Cloud/CloudAppTelemetrySignal";
import { isNoRecordedValueDataPoint } from "Common/Types/AnalyticsDatabase/MetricRecordedValue";

type MetricTimestamp = {
  nano: string;
  db: string;
  date: Date;
};

// By database id, then by reporting agent: a batch's engine readings so far.
type DatabaseEngineReadingsBuffer = Map<
  string,
  Map<string, DatabaseEngineReadingAccumulators>
>;

/*
 * ------------------------------------------------------------------
 * Kubernetes snapshot metric write-back
 * ------------------------------------------------------------------
 *
 * The Kubernetes list pages (Pods, Nodes, Namespaces, ...) need a
 * "latest CPU + memory per resource" lookup that's fast and free of
 * ClickHouse aggregation. We achieve that by mirroring the most
 * recent point of a small allow-list of metrics into Postgres, on
 * the row that already represents that resource (KubernetesResource
 * for Pods/Nodes, KubernetesContainer for individual containers).
 *
 * Snapshot writes are best-effort: failures must never affect
 * ClickHouse ingest.
 *
 * Allow-list (lowercased) of metric names whose latest point we
 * mirror. Anything else is ignored entirely, so the cost on
 * non-Kubernetes batches is one Set.has check per datapoint.
 */
/*
 * The k8s_cluster receiver's per-node allocatable CPU (cores). Not a
 * displayed metric — its latest value is cached per node and used as
 * the denominator that turns the cores-valued `*.cpu.utilization`
 * metrics into a true "% of node allocatable CPU".
 */
const K8S_NODE_ALLOCATABLE_CPU_METRIC: string = "k8s.node.allocatable_cpu";

/*
 * The k8s_cluster receiver's per-node allocatable memory (bytes). Like
 * allocatable CPU, not a displayed metric — its latest value is cached
 * per node and used as the denominator that turns the bytes-valued
 * `*.memory.usage` metrics into a true "% of node allocatable memory".
 */
const K8S_NODE_ALLOCATABLE_MEMORY_METRIC: string =
  "k8s.node.allocatable_memory";

/*
 * A volume's usage, as the kubeletstats receiver's `volume` group reports
 * it for each volume a running pod mounts. The kubernetes-agent names a
 * persistent volume claim's volume by `k8s.persistentvolumeclaim.name`
 * (its kubeletstats extra_metadata_labels), and the latest point of each is
 * mirrored onto the claim's row: its used, free and capacity on the
 * Persistent Volume Claims pages (#9539). Every other volume - a pod's
 * configMap, secret or service account token - names no claim and is
 * stored, never mirrored.
 */
const K8S_VOLUME_CAPACITY_METRIC: string = "k8s.volume.capacity";
const K8S_VOLUME_AVAILABLE_METRIC: string = "k8s.volume.available";
const K8S_VOLUME_INODES_METRIC: string = "k8s.volume.inodes";
const K8S_VOLUME_INODES_FREE_METRIC: string = "k8s.volume.inodes.free";

/*
 * A node's disks (#9645): its root filesystem, as the kubeletstats node
 * group reports it - the disk the kubelet evicts pods by - and the
 * filesystem its container images live on, which the kubelet reports as
 * every container's root filesystem (the same reading for each container of
 * the node: its image filesystem's). Mirrored onto the node's row
 * (KubernetesResourceService.bulkUpdateLatestNodeFilesystems), the image
 * filesystem only when one scrape shows it is a disk of its own.
 */
const K8S_NODE_FS_CAPACITY_METRIC: string = "k8s.node.filesystem.capacity";
const K8S_NODE_FS_AVAILABLE_METRIC: string = "k8s.node.filesystem.available";
const K8S_CONTAINER_FS_CAPACITY_METRIC: string =
  "container.filesystem.capacity";
const K8S_CONTAINER_FS_AVAILABLE_METRIC: string =
  "container.filesystem.available";

const K8S_NODE_FILESYSTEM_METRIC_NAMES: ReadonlySet<string> = new Set([
  K8S_NODE_FS_CAPACITY_METRIC,
  K8S_NODE_FS_AVAILABLE_METRIC,
  K8S_CONTAINER_FS_CAPACITY_METRIC,
  K8S_CONTAINER_FS_AVAILABLE_METRIC,
]);

const K8S_SNAPSHOT_METRIC_NAMES: ReadonlySet<string> = new Set([
  "k8s.pod.cpu.utilization",
  "k8s.pod.memory.usage",
  "k8s.node.cpu.utilization",
  "k8s.node.memory.usage",
  "container.cpu.utilization",
  "container.memory.usage",
  K8S_NODE_ALLOCATABLE_CPU_METRIC,
  K8S_NODE_ALLOCATABLE_MEMORY_METRIC,
  K8S_VOLUME_CAPACITY_METRIC,
  K8S_VOLUME_AVAILABLE_METRIC,
  K8S_VOLUME_INODES_METRIC,
  K8S_VOLUME_INODES_FREE_METRIC,
  ...K8S_NODE_FILESYSTEM_METRIC_NAMES,
]);

/*
 * Docker snapshot metrics — emitted by the docker_stats receiver
 * with container.id / container.name / container.image.name as
 * resource attributes. Container row inventory is upserted from
 * these in the same pass as the ClickHouse insert. container.uptime
 * dates the container's current run (its row's resourceCreationTimestamp),
 * and the Compose / Swarm / Testcontainers labels the agent copies onto
 * every metric become the row's labels (CONTAINER_CLASSIFIER_LABEL_KEYS).
 */
const DOCKER_SNAPSHOT_METRIC_NAMES: ReadonlySet<string> = new Set([
  "container.cpu.utilization",
  "container.memory.usage.total",
  "container.uptime",
]);

/*
 * Podman snapshot metrics — emitted by the docker_stats receiver
 * against the Podman socket (Podman exposes a Docker-compatible API)
 * with container.id / container.name / container.image.name as
 * resource attributes. Container row inventory is upserted from
 * these in the same pass as the ClickHouse insert — uptime and labels
 * exactly as for Docker.
 */
const PODMAN_SNAPSHOT_METRIC_NAMES: ReadonlySet<string> = new Set([
  "container.cpu.utilization",
  "container.memory.usage.total",
  "container.uptime",
]);

/*
 * Docker Swarm task metrics — emitted by the same docker_stats receiver
 * the swarm agent runs on each node. Swarm task containers are named
 * `<service>.<slot|nodeId>.<taskId>`, so the task id (the DockerSwarmResource
 * Task externalId `task/<taskId>`) is the last dot-segment of
 * resource.container.name. The latest CPU/memory point is mirrored onto the
 * matching Task row (created by the inventory poller); a metric for a task
 * not yet inventoried is a no-op that the next snapshot reconciles.
 */
const DOCKER_SWARM_TASK_METRIC_NAMES: ReadonlySet<string> = new Set([
  "container.cpu.utilization",
  "container.memory.usage.total",
  "container.memory.percent",
]);

/*
 * How one cloud managed-compute snapshot metric turns into the CPU percent
 * / memory bytes mirrored onto a CloudResourceInstance row.
 *
 *   cpuPercent      — already a percentage, whatever the unit string says
 *                     (the awsecscontainermetrics receiver's *.cpu.utilized).
 *   cpuRatio        — a [0, 1] ratio unless the unit is "%" (docker_stats'
 *                     container.cpu.utilization is a percent, read as "%"
 *                     whatever unit it declared; see cpuValueToPercent).
 *   memoryMegabytes — megabytes (awsecscontainermetrics *.memory.utilized).
 *   memoryBytes     — bytes.
 */
type CloudSnapshotMetricKind =
  | "cpuPercent"
  | "cpuRatio"
  | "memoryMegabytes"
  | "memoryBytes";

interface CloudSnapshotMetricSpec {
  kind: CloudSnapshotMetricKind;
  /*
   * Precedence when several points in one batch describe the same instance.
   * An ECS task has several containers, and the awsecscontainermetrics
   * receiver emits a point per container AND a point for the task; since
   * every one of them resolves to the same instance (the task id — see
   * CloudInstanceIdentity), the task-level point is the one the Instances
   * tab must show, whichever order the collector put them in. Higher wins.
   */
  rank: number;
}

const CLOUD_SNAPSHOT_RANK_CONTAINER: number = 0;
const CLOUD_SNAPSHOT_RANK_TASK: number = 1;

/*
 * Cloud managed-compute snapshot metrics. ECS tasks report through the
 * awsecscontainermetrics receiver (ecs.task.* and container.*, the
 * task-level series duplicating the container ones at a coarser grain);
 * Cloud Run, Container Apps and docker_stats-style sidecars report
 * container.cpu.utilization / container.memory.usage.total. The instance
 * is whichever identity attribute the resource carries first
 * (CloudInstanceIdentity), and the latest point per instance is mirrored
 * onto the matching CloudResourceInstance row.
 */
const CLOUD_SNAPSHOT_METRICS: ReadonlyMap<string, CloudSnapshotMetricSpec> =
  new Map<string, CloudSnapshotMetricSpec>([
    [
      "ecs.task.cpu.utilized",
      { kind: "cpuPercent", rank: CLOUD_SNAPSHOT_RANK_TASK },
    ],
    [
      "ecs.task.memory.utilized",
      { kind: "memoryMegabytes", rank: CLOUD_SNAPSHOT_RANK_TASK },
    ],
    [
      "ecs.task.memory.usage",
      { kind: "memoryBytes", rank: CLOUD_SNAPSHOT_RANK_TASK },
    ],
    [
      "container.cpu.utilized",
      { kind: "cpuPercent", rank: CLOUD_SNAPSHOT_RANK_CONTAINER },
    ],
    [
      "container.memory.utilized",
      { kind: "memoryMegabytes", rank: CLOUD_SNAPSHOT_RANK_CONTAINER },
    ],
    [
      "container.memory.usage",
      { kind: "memoryBytes", rank: CLOUD_SNAPSHOT_RANK_CONTAINER },
    ],
    [
      "container.cpu.utilization",
      { kind: "cpuRatio", rank: CLOUD_SNAPSHOT_RANK_CONTAINER },
    ],
    [
      "container.memory.usage.total",
      { kind: "memoryBytes", rank: CLOUD_SNAPSHOT_RANK_CONTAINER },
    ],
  ]);

const CLOUD_SNAPSHOT_METRIC_NAMES: ReadonlySet<string> = new Set(
  CLOUD_SNAPSHOT_METRICS.keys(),
);

/*
 * The Proxmox / Ceph snapshot scan (metric-name allow-lists, buffer
 * entry shapes, per-datapoint fold and the cluster-extras derive) is
 * the pure, unit-tested module
 * Common/Server/Utils/Telemetry/ProxmoxCephSnapshotScan.ts — this
 * service only walks the OTLP payload and flushes the folded buffers
 * to the Proxmox/Ceph services below.
 *
 * The VMware snapshot scan (vcenter.* allow-list, resource-attribute
 * identity resolution, the summed-count fold, powered-on inference and
 * the vCenter-extras derive) is the sibling pure module
 * Common/Server/Utils/Telemetry/VMwareSnapshotScan.ts, flushed to
 * VMwareResourceService / VMwareVCenterService the same way.
 */

interface ResourceMetricBufferEntry {
  kind: string;
  namespaceKey: string;
  name: string;
  cpuPercent: number | null;
  memoryBytes: number | null;
  memoryPercent: number | null;
  observedAt: Date;
  controllerDeploymentName: string | null;
  controllerCronJobName: string | null;
}

interface ContainerMetricBufferEntry {
  podNamespaceKey: string;
  podName: string;
  name: string;
  cpuPercent: number | null;
  memoryBytes: number | null;
  observedAt: Date;
}

// A persistent volume claim's usage, as the batch last reported it.
interface VolumeClaimMetricBufferEntry {
  namespaceKey: string;
  claimName: string;
  capacityBytes: number | null;
  availableBytes: number | null;
  inodes: number | null;
  inodesFree: number | null;
  /*
   * When each reading was taken: every pod that mounts the claim reports
   * it, and the latest point of each wins.
   */
  capacityAt: Date | null;
  availableAt: Date | null;
  inodesAt: Date | null;
  inodesFreeAt: Date | null;
  observedAt: Date;
}

// One reading of a node's disk, and when it was taken.
interface NodeFilesystemReading {
  value: number;
  at: Date;
}

// A node's disks, as the batch last reported them.
interface NodeFilesystemBufferEntry {
  nodeName: string;
  rootCapacity: NodeFilesystemReading | null;
  rootAvailable: NodeFilesystemReading | null;
  imageCapacity: NodeFilesystemReading | null;
  imageAvailable: NodeFilesystemReading | null;
  observedAt: Date;
}

interface DockerContainerMetricBufferEntry {
  containerName: string;
  containerId: string | null;
  imageName: string | null;
  cpuPercent: number | null;
  memoryBytes: number | null;
  observedAt: Date;
  // CONTAINER_CLASSIFIER_LABEL_KEYS found on the metrics; null when none.
  labels: JSONObject | null;
  // Metric time − container.uptime, from the newest uptime point.
  startedAt: Date | null;
}

interface DockerSwarmTaskMetricBufferEntry {
  taskExternalId: string; // task/<taskId>
  cpuPercent: number | null;
  memoryBytes: number | null;
  memoryPercent: number | null;
  observedAt: Date;
}

interface PodmanContainerMetricBufferEntry {
  containerName: string;
  containerId: string | null;
  imageName: string | null;
  cpuPercent: number | null;
  memoryBytes: number | null;
  observedAt: Date;
  // CONTAINER_CLASSIFIER_LABEL_KEYS found on the metrics; null when none.
  labels: JSONObject | null;
  // Metric time − container.uptime, from the newest uptime point.
  startedAt: Date | null;
}

/*
 * One folded value for one instance, with what it takes to decide whether
 * the next point for the same instance replaces it: a higher-ranked point
 * always wins (task over container), a same-ranked point wins when it is
 * not older. Tracked per field, so a task-level CPU point never vetoes the
 * only memory point the batch carried.
 */
interface CloudSnapshotSample {
  value: number;
  rank: number;
  observedAt: Date;
}

interface CloudResourceInstanceMetricBufferEntry {
  instanceName: string;
  cpu: CloudSnapshotSample | null;
  memory: CloudSnapshotSample | null;
}

class MetricStorageFlushError extends Error {
  public constructor(error: unknown) {
    const message: string =
      error instanceof Error ? error.message : String(error);
    super(`Failed to flush metrics to ClickHouse: ${message}`);
    this.name = "MetricStorageFlushError";

    if (error instanceof Error && error.stack) {
      this.stack = `${this.stack}\nCaused by: ${error.stack}`;
    }
  }
}

export default class OtelMetricsIngestService extends OtelIngestBaseService {
  /*
   * Optional ClickHouse settings for metric fan-in batches. By default we do
   * NOT set `distributed_foreground_insert=1` so ClickHouse's
   * `distributed_background_insert_batch=1` coalesces distributed shard writes
   * instead of blocking every flush on synchronous MV execution across remote
   * shards (#11741). Operators or strict-read tests that need synchronous
   * distributed delivery can opt in via
   * TELEMETRY_METRICS_DISTRIBUTED_FOREGROUND_INSERT=true.
   */
  public static getMetricsClickhouseSettings():
    | Record<string, string | number | boolean>
    | undefined {
    if (
      parseBooleanEnvVar(
        "TELEMETRY_METRICS_DISTRIBUTED_FOREGROUND_INSERT",
        false,
      )
    ) {
      return {
        distributed_foreground_insert: 1,
      };
    }

    return undefined;
  }

  /*
   * Hand accumulated metric rows to the shared fan-in writer, which batches
   * them ACROSS jobs and inserts through a small per-pod concurrency gate
   * (see TelemetryFanInWriter). Awaiting this method is only the writer's
   * acceptance/backpressure gate — durability acks land in `pendingAcks`
   * and MUST be awaited before the job completes (ack-after-flush).
   */
  private static async submitMetricsBuffer(
    metrics: Array<JSONObject>,
    pendingAcks: Array<Promise<void>>,
    force: boolean = false,
  ): Promise<void> {
    while (
      metrics.length >= TELEMETRY_METRIC_FLUSH_BATCH_SIZE ||
      (force && metrics.length > 0)
    ) {
      const batch: Array<JSONObject> = metrics.splice(
        0,
        Math.min(metrics.length, TELEMETRY_METRIC_FLUSH_BATCH_SIZE),
      );

      if (batch.length === 0) {
        continue;
      }

      const clickhouseSettings:
        | Record<string, string | number | boolean>
        | undefined = this.getMetricsClickhouseSettings();

      const submission: FanInSubmitResult = await TelemetryFanInWriter.submit(
        MetricService,
        batch,
        clickhouseSettings ? { clickhouseSettings } : undefined,
      );
      void submission.flushed.then(
        () => {
          TelemetryUsageIngestTracker.recordRows({
            tableName: AnalyticsTableName.Metric,
            rows: batch,
            timestampColumn: "time",
          });
        },
        () => {
          // Do not meter rows whose ClickHouse flush failed.
        },
      );
      pushObservedAck(pendingAcks, submission.flushed, (error: Error) => {
        return new MetricStorageFlushError(error);
      });
    }
  }

  @CaptureSpan()
  public static async ingestMetrics(
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> {
    try {
      if (!(req as TelemetryRequest).projectId) {
        throw new BadRequestException(
          "Invalid request - projectId not found in request.",
        );
      }

      /*
       * Acknowledge only after queue admission. Raw bytes still pass through
       * unchanged; protobuf decode and normalization remain in the worker.
       */
      try {
        await MetricsQueueService.addMetricIngestJob(req as TelemetryRequest);
      } catch {
        // Do not expose backend errors or payloads to the exporter.
        return Response.sendCustomResponse(
          req,
          res,
          503,
          { message: "Telemetry queue unavailable. Please retry." },
          // When to send it again (QueueUnavailable, #12923).
          { "Retry-After": String(QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS) },
        );
      }

      Response.sendEmptySuccessResponse(req, res);

      return;
    } catch (err) {
      return next(err);
    }
  }

  @CaptureSpan()
  public static async processMetricsFromQueue(
    req: ExpressRequest,
  ): Promise<void> {
    await this.processMetricsAsync(req);
  }

  /*
   * When a metrics batch reached OneUptime, in unix nanoseconds: the ingest
   * endpoint's stamp (TelemetryRequest.receivedAt), or now for a batch that
   * carries none. Never later than now - the endpoint's clock may run a
   * little ahead of the worker's.
   */
  public static getBatchArrivalUnixNano(
    receivedAt: Date | string | undefined,
    nowUnixNano: number = OneUptimeDate.getCurrentDateAsUnixNano(),
  ): number {
    if (!receivedAt) {
      return nowUnixNano;
    }

    const receivedAtMs: number = new Date(receivedAt).getTime();

    if (!Number.isFinite(receivedAtMs) || receivedAtMs <= 0) {
      return nowUnixNano;
    }

    return Math.min(receivedAtMs * 1_000_000, nowUnixNano);
  }

  /*
   * Walk an entire metrics batch once and apply Host metadata + cached
   * stats per unique host.name in a single UPDATE per host. The per-
   * resource enrichment in the main for-loop only sees one scraper's
   * data at a time, so cpuCores / totalMemoryBytes / processCount
   * couldn't be merged with osType / hostArch (which live on every
   * resource). On macOS-sized batches with 600+ process resources,
   * the per-resource path also doesn't reliably reach the cpu / memory
   * / processes scraper resources, leaving those columns null. This
   * batch-level pass collapses every resourceMetric for the same host
   * into one merged write.
   */
  @CaptureSpan()
  private static async runBatchHostEnrichment(data: {
    projectId: ObjectID;
    resourceMetrics: JSONArray;
  }): Promise<void> {
    interface HostEnrichmentEntry {
      osType: string | null;
      // os.name: "Android" makes the host's OS type android (HostOperatingSystem).
      osName: string | null;
      osVersion: string | null;
      hostId: string | null;
      hostArch: string | null;
      hostType: string | null;
      hostIpAddresses: string | null;
      cpuCores: number | null;
      totalMemoryBytes: number | null;
      processCount: number | null;
      /*
       * The oneuptime.agent.version the host's collector stamps (the host
       * guide's config does). Written with the rest of the batch's host
       * facts, so a new or upgraded collector's version shows on the host
       * with its first batch instead of waiting for the next fenced
       * maintenance pass.
       */
      agentVersion: string | null;
      hasInfraSignal: boolean;
      labelNames: Set<string>;
      /*
       * What the host reported in this batch: CPU, memory, swap, the
       * fullest disk, inodes, load, when it started and its failed systemd
       * units (HostReadingsScan), merged across the batch's resources - one
       * per hostmetrics scraper, one per systemd unit.
       */
      readings: HostReadings;
    }

    const aggregator: Map<string, HostEnrichmentEntry> = new Map();
    const receivedAt: Date = OneUptimeDate.getCurrentDate();

    for (const resourceMetric of data.resourceMetrics) {
      const rm: JSONObject = resourceMetric as JSONObject;
      const ras: JSONArray =
        ((rm["resource"] as JSONObject)?.["attributes"] as JSONArray) || [];

      /*
       * Mirror the phantom-host gate from `autoDiscoverHost`: require
       * explicit host.name and refuse whatever is not a host's own
       * telemetry (getNotAHostReason - Kubernetes, a container engine, a
       * container, an application's SDK). Application SDKs inside pods set
       * host.name to the pod's container hostname (the pod name) and
       * os.type=linux, which used to slip into the Host table from this
       * batch-enrichment pass even after autoDiscoverHost rejected the same
       * batch. k8s pods/nodes belong in KubernetesResource (kind=Pod /
       * kind=Node), and Docker / Podman hosts in their own tables — none of
       * them lands here.
       */
      const hostName: string | null = OtelIngestBaseService.getStringAttribute(
        ras,
        "host.name",
      );
      if (!hostName) {
        continue;
      }

      if (this.getNotAHostReason(ras)) {
        continue;
      }

      /*
       * A browser's or a mobile app's metrics are its RUM application's,
       * as autoDiscoverHost refuses them: a kiosk app that names its device
       * in host.name, with the os.type its SDK sets, is not a Host.
       */
      if (this.getRumClientType(ras)) {
        continue;
      }

      const sms: JSONArray = (rm["scopeMetrics"] as JSONArray) || [];

      /*
       * A database's engine telemetry (collector DB receiver, Database
       * Agent) carries the host.name / os.type of the machine the collector
       * runs on, not of anything it describes — the same batches
       * autoDiscoverHost refuses. One that also carries host metrics is a
       * host agent and is enriched as usual.
       */
      if (this.isDatabaseEngineResourceWithoutHostMetrics(ras, sms)) {
        continue;
      }

      let entry: HostEnrichmentEntry | undefined = aggregator.get(hostName);
      if (!entry) {
        entry = {
          osType: null,
          osName: null,
          osVersion: null,
          hostId: null,
          hostArch: null,
          hostType: null,
          hostIpAddresses: null,
          cpuCores: null,
          totalMemoryBytes: null,
          processCount: null,
          agentVersion: null,
          hasInfraSignal: false,
          labelNames: new Set<string>(),
          readings: {},
        };
        aggregator.set(hostName, entry);
      }

      entry.readings = mergeHostReadings(
        entry.readings,
        scanHostReadings({
          resourceAttributes: ras,
          scopeMetrics: sms,
          receivedAt: receivedAt,
        }),
      );

      const labelNamesForResource: Array<string> =
        extractOneuptimeLabelNames(ras);
      for (const labelName of labelNamesForResource) {
        entry.labelNames.add(labelName);
      }

      if (!entry.osType) {
        entry.osType = OtelIngestBaseService.getStringAttribute(ras, "os.type");
      }
      if (!entry.osName) {
        entry.osName = OtelIngestBaseService.getStringAttribute(ras, "os.name");
      }
      if (!entry.osVersion) {
        entry.osVersion =
          OtelIngestBaseService.getStringAttribute(ras, "os.description") ||
          OtelIngestBaseService.getStringAttribute(ras, "os.version");
      }
      if (!entry.hostId) {
        entry.hostId = OtelIngestBaseService.getStringAttribute(ras, "host.id");
      }
      if (!entry.hostArch) {
        entry.hostArch = OtelIngestBaseService.getStringAttribute(
          ras,
          "host.arch",
        );
      }
      if (!entry.hostType) {
        entry.hostType = OtelIngestBaseService.getStringAttribute(
          ras,
          "host.type",
        );
      }
      if (!entry.hostIpAddresses) {
        const ips: Array<string> =
          OtelIngestBaseService.getStringArrayAttribute(ras, "host.ip");
        entry.hostIpAddresses = normalizeHostIpAddresses(ips);
      }
      if (!entry.agentVersion) {
        entry.agentVersion = OtelIngestBaseService.getStringAttribute(
          ras,
          "oneuptime.agent.version",
        );
      }

      const stats: {
        hasInfraSignal: boolean;
        cpuCores?: number;
        totalMemoryBytes?: number;
        processCount?: number;
      } = OtelIngestBaseService.scanHostInfraStatsFromMetrics(sms);

      if (stats.hasInfraSignal) {
        entry.hasInfraSignal = true;
      }
      if (stats.cpuCores !== undefined && entry.cpuCores === null) {
        entry.cpuCores = stats.cpuCores;
      }
      if (
        stats.totalMemoryBytes !== undefined &&
        entry.totalMemoryBytes === null
      ) {
        entry.totalMemoryBytes = stats.totalMemoryBytes;
      }
      if (stats.processCount !== undefined && entry.processCount === null) {
        entry.processCount = stats.processCount;
      }
    }

    for (const [hostName, entry] of aggregator) {
      /*
       * Phantom-host gate: only touch the row if we have at least one
       * real host signal (an OS, or any system./process. metric in this
       * batch). A container runtime is no longer one: the resources that
       * carry it were refused above.
       */
      if (!entry.osType && !entry.hasInfraSignal) {
        continue;
      }

      try {
        let host: Host = await HostService.findOrCreateByHostIdentifier({
          projectId: data.projectId,
          hostIdentifier: hostName,
        });

        if (!host._id) {
          continue;
        }

        const extras: Parameters<typeof HostService.updateLastSeen>[1] = {
          osType: entry.osType ?? undefined,
          osName: entry.osName ?? undefined,
          osVersion: entry.osVersion ?? undefined,
          hostId: entry.hostId ?? undefined,
          hostArch: entry.hostArch ?? undefined,
          hostType: entry.hostType ?? undefined,
          hostIpAddresses: entry.hostIpAddresses ?? undefined,
          cpuCores: entry.cpuCores ?? undefined,
          totalMemoryBytes: entry.totalMemoryBytes ?? undefined,
          processCount: entry.processCount ?? undefined,
          agentVersion: entry.agentVersion ?? undefined,
          readings: hasHostReadings(entry.readings)
            ? toHostReadingColumns(entry.readings)
            : undefined,
        };

        const heartbeat: ResourceHeartbeatResult =
          await HostService.updateLastSeen(
            new ObjectID(host._id.toString()),
            extras,
          );

        /*
         * HostService's memo named a host deleted since (it keeps an answer
         * for a minute, and another process deleted it): ask again past the
         * memo - which creates the host anew when nothing answers, as on
         * first contact - and write the heartbeat there.
         */
        if (heartbeat?.isRowGone) {
          host = await HostService.findOrCreateByHostIdentifier({
            projectId: data.projectId,
            hostIdentifier: hostName,
            bypassMemo: true,
          });

          if (!host._id) {
            continue;
          }

          await HostService.updateLastSeen(
            new ObjectID(host._id.toString()),
            extras,
          );
        }

        if (entry.labelNames.size > 0) {
          const labelIds: Array<ObjectID> =
            await LabelService.findOrCreateLabelsByNames({
              projectId: data.projectId,
              labelNames: Array.from(entry.labelNames),
            });
          if (labelIds.length > 0) {
            await HostService.attachLabels({
              hostId: new ObjectID(host._id.toString()),
              labelIds,
            });
          }
        }
      } catch (hostError) {
        logger.warn(
          `Batch host enrichment write for "${hostName}" failed: ${hostError instanceof Error ? hostError.message : String(hostError)}`,
        );
      }
    }
  }

  @CaptureSpan()
  @TelemetryBatch()
  private static async processMetricsAsync(req: ExpressRequest): Promise<void> {
    /*
     * Durability acks from the fan-in writer, one per submitted batch. The
     * job only completes once every ack has resolved (ack-after-flush), so
     * a payload whose rows never landed fails and is retried by BullMQ.
     * Declared outside the try so the catch can settle them — an error
     * thrown mid-processing must not leave rejected acks unobserved.
     */
    const pendingAcks: Array<Promise<void>> = [];

    try {
      const resourceMetrics: JSONArray = req.body[
        "resourceMetrics"
      ] as JSONArray;

      if (!resourceMetrics || !Array.isArray(resourceMetrics)) {
        /*
         * Nothing to ingest: the payload carried no resourceMetrics (a
         * body that expired before the worker ran fails its job
         * instead, with TelemetryBodyMissingError). Skip, do NOT
         * throw: this runs in the worker after the 200 was already sent, so
         * throwing only burns retries (the body won't reappear) and masks
         * the real first-attempt error behind "Invalid resourceMetrics format".
         */
        logger.warn(
          "No resourceMetrics to ingest (empty body); skipping batch.",
        );
        logger.warn(getLogAttributesFromRequest(req as RequestLike));
        return;
      }

      /*
       * Canonicalize host.name casing before host enrichment and the main
       * loop both read it — so the resolved hostIdentifier and the stored
       * resource.host.name attribute share one casing and the host-detail
       * pages keep matching via the fast query path.
       */
      OtelIngestBaseService.normalizeHostNameAttributesInPlace(resourceMetrics);

      // Whose telemetry the batch is: null for most projects (#6355, #6386).
      const attribution: TelemetryIngestAttribution | null =
        (req as TelemetryRequest).telemetryIngestAttribution || null;
      const budgetMeter: TelemetryIngestionBudgetBatchMeter | null =
        (req as TelemetryRequest).telemetryIngestionBudgetMeter || null;

      /*
       * Proxmox VE's built-in OpenTelemetry push speaks its own dialect
       * (proxmox_* names, no `id` label, `proxmox.cluster` instead of
       * `proxmox.cluster.name`). Translate it to the pve_* shape the
       * Proxmox pages, catalog and alert templates read — before cluster
       * discovery, routing and the snapshot scan see the batch.
       */
      normalizeProxmoxNativePushInPlace(resourceMetrics);

      const dbMetrics: Array<JSONObject> = [];
      const serviceDictionary: Dictionary<TelemetryServiceMetadata> = {};

      const metricCatalog: MetricCatalog = new MetricCatalog();
      const metricNameServiceNameMap: Dictionary<MetricType> =
        metricCatalog.metricNameServiceNameMap;
      let totalMetricsProcessed: number = 0;
      const projectId: ObjectID = (req as TelemetryRequest).projectId;

      /*
       * `db.client.*` datapoints that name a database server get that
       * server's endpoint key on their own row. Memoized for this request
       * only — see DatabaseCallEntityKeys.
       */
      const databaseCallEntityKeys: DatabaseCallEntityKeyResolver =
        new DatabaseCallEntityKeyResolver(projectId);

      /*
       * Broker-metric and messaging-client datapoints (and any datapoint
       * carrying `messaging.system`) get their queue's key on their own
       * row. Memoized for this request only — see MessagingEntityKeys.
       */
      const messagingEntityKeys: MessagingEntityKeyResolver =
        new MessagingEntityKeyResolver(projectId);

      /*
       * The cloud resources the rows of a cloud-monitoring receiver name
       * (Azure Monitor, CloudWatch, Cloud Monitoring) - one per datapoint,
       * collected for discovery once the rows are written. Memoized for
       * this request only - see CloudMonitoredResources.
       */
      const cloudMonitoredResources: CloudMonitoredResourceCollector =
        new CloudMonitoredResourceCollector();

      /*
       * Hosts already heartbeated in this batch. The hostmetrics receiver
       * emits one ResourceMetrics per scraper, all carrying the same
       * host.name — without this set we'd write a heartbeat row per
       * scraper instead of one per host per ingest call.
       */
      const hostHeartbeatHostNames: Set<string> = new Set<string>();

      /*
       * Per-host newest datapoint timestamp across the WHOLE payload,
       * collected up-front because the heartbeat for a host is emitted
       * on the first resource that carries its host.name (see the
       * dedup set above) — but the hostmetrics receiver spreads a
       * host's datapoints across many resources, and a collector
       * retry/backoff can even merge several scrape cycles into one
       * export. Scanning only the first resource would stamp the
       * heartbeat with whichever scraper iterates first instead of the
       * newest scrape the payload proves.
       */
      const hostMaxDatapointTimeNano: Map<string, number> = new Map<
        string,
        number
      >();
      /*
       * The event loop is handed back by the time the work took, not every
       * so many resources, metrics or datapoints: a datapoint's work grows
       * with what it carries (its attributes, its buckets), so a count
       * bounds nothing. One budget for the batch - this scan, then every
       * resource, scope, metric and datapoint of the main loop
       * (Common/Server/Utils/EventLoop.ts).
       */
      const eventLoopBudget: EventLoopBudget = new EventLoopBudget();

      for (const rm of resourceMetrics) {
        /*
         * This scan runs OUTSIDE the per-resource try/catch of the
         * main loop, so a malformed resource (null entry, non-array
         * attributes / scopeMetrics — all reachable via the OTLP/JSON
         * path) must be skipped here, not thrown: a throw would fail
         * the whole batch instead of the one bad resource.
         */
        if (eventLoopBudget.isSpent()) {
          await eventLoopBudget.handBack();
        }
        const resourceForScan: JSONObject | undefined = (
          rm as JSONObject | null
        )?.["resource"] as JSONObject | undefined;
        const attributesForScan: unknown = resourceForScan?.["attributes"];
        const hostNameForScan: string | null = Array.isArray(attributesForScan)
          ? OtelIngestBaseService.getHostNameFromAttributes(
              attributesForScan as JSONArray,
            )
          : null;
        if (!hostNameForScan) {
          continue;
        }
        const scopeMetricsForMax: unknown = (rm as JSONObject)["scopeMetrics"];
        const resourceMax: number | null = Array.isArray(scopeMetricsForMax)
          ? await this.getMaxDatapointTimeUnixNano(
              scopeMetricsForMax as JSONArray,
              eventLoopBudget,
            )
          : null;
        if (
          resourceMax !== null &&
          resourceMax > (hostMaxDatapointTimeNano.get(hostNameForScan) ?? 0)
        ) {
          hostMaxDatapointTimeNano.set(hostNameForScan, resourceMax);
        }
      }

      /*
       * Snapshot buffers keyed by cluster ID. Inner maps key by the
       * unique tuple of the resource being tracked so multiple
       * datapoints across a batch collapse into a single UPDATE.
       */
      const k8sResourceMetricsBuffer: Map<
        string,
        Map<string, ResourceMetricBufferEntry>
      > = new Map();
      const k8sContainerMetricsBuffer: Map<
        string,
        Map<string, ContainerMetricBufferEntry>
      > = new Map();
      const k8sVolumeClaimMetricsBuffer: Map<
        string,
        Map<string, VolumeClaimMetricBufferEntry>
      > = new Map();
      const k8sNodeFilesystemBuffer: Map<
        string,
        Map<string, NodeFilesystemBufferEntry>
      > = new Map();
      const dockerContainerMetricsBuffer: Map<
        string,
        Map<string, DockerContainerMetricBufferEntry>
      > = new Map();
      const podmanContainerMetricsBuffer: Map<
        string,
        Map<string, PodmanContainerMetricBufferEntry>
      > = new Map();
      const dockerSwarmTaskMetricsBuffer: Map<
        string,
        Map<string, DockerSwarmTaskMetricBufferEntry>
      > = new Map();
      const cloudResourceInstanceMetricsBuffer: Map<
        string,
        Map<string, CloudResourceInstanceMetricBufferEntry>
      > = new Map();
      const proxmoxResourceMetricsBuffer: Map<
        string,
        Map<string, ProxmoxResourceBufferEntry>
      > = new Map();
      const proxmoxClusterSnapshotBuffer: Map<
        string,
        ProxmoxClusterSnapshotBufferEntry
      > = new Map();
      /*
       * Per cluster: the native-push nodes this batch's live nodes
       * reported as not reporting, for the inventory flush.
       */
      /*
       * OpenStack parts folded per cloud: see OpenStackSnapshotScan. The counts
       * are read back from the inventory at flush, so nothing here counts.
       */
      const openStackResourceBuffer: Map<
        string,
        Map<string, OpenStackResourceBufferEntry>
      > = new Map();
      // What scrapes said of services a cloud may not run: never a row of its own.
      const openStackOptionalServiceScrapes: Map<
        string,
        Map<string, OpenStackOptionalServiceScrape>
      > = new Map();
      const proxmoxSilentNodeReports: Map<string, ProxmoxSilentNodeReport> =
        new Map();
      const vmwareResourceMetricsBuffer: Map<
        string,
        Map<string, VMwareResourceBufferEntry>
      > = new Map();
      const vmwareVCenterSnapshotBuffer: Map<
        string,
        VMwareVCenterSnapshotBufferEntry
      > = new Map();
      /*
       * Each VM's and resource pool's resource block, by vCenter and part:
       * the attributes and the resource its metrics are stored under, which
       * the swap rates the VMware flush writes as OneUptime's own metrics
       * carry too (#11468).
       */
      const vmwareSwapRateContexts: Map<
        string,
        Map<string, VMwareSwapRateRowContext>
      > = new Map();
      const cephResourceMetricsBuffer: Map<
        string,
        Map<string, CephResourceBufferEntry>
      > = new Map();
      const cephClusterSnapshotBuffer: Map<
        string,
        CephClusterSnapshotBufferEntry
      > = new Map();
      const storageArrayResourceMetricsBuffer: Map<
        string,
        Map<string, StorageArrayResourceBufferEntry>
      > = new Map();
      const storageArraySnapshotBuffer: Map<
        string,
        StorageArraySnapshotBufferEntry
      > = new Map();
      /*
       * The platform each storage array's agent declared in
       * `storage.system`, normalized, by array id. Only a fallback for what
       * the metric names imply — see flushStorageArraySnapshotBuffers.
       */
      const storageArrayDeclaredSystems: Map<string, string> = new Map();
      /*
       * XCP-ng pools, per pool (XcpNgSnapshotScan): the inventory rows this
       * batch's blocks carried, whether each pool was read, and what Xen
       * Orchestra called the pool and itself. Counts are recounted from the
       * inventory at flush: one scrape of a big pool can arrive split
       * across several requests.
       */
      const xcpNgResourceBuffer: Map<string, XcpNgPoolResourceBuffer> =
        new Map();
      const xcpNgPoolSnapshotBuffer: Map<string, XcpNgPoolSnapshotBufferEntry> =
        new Map();
      const xcpNgReportedNames: Map<
        string,
        { reportedName: string | null; xenOrchestraName: string | null }
      > = new Map();
      /*
       * Per database, per reporting agent: this batch's datapoints of the
       * queries the database's alert templates read
       * (DatabaseEngineReadingsScan), stored on the database once the rows
       * have landed (flushDatabaseEngineReadings).
       */
      const databaseEngineReadingsBuffer: DatabaseEngineReadingsBuffer =
        new Map();
      const iotResourceMetricsBuffer: Map<
        string,
        Map<string, IoTDeviceBufferEntry>
      > = new Map();
      const iotFleetSnapshotBuffer: Map<string, IoTFleetSnapshotBufferEntry> =
        new Map();

      /*
       * Project + service-scoped pipeline rules, once per batch (kept a
       * minute). A read that fails answers the last one's (#12532); a
       * project never read on this server goes on without them, logged
       * once a minute, not for each batch.
       */
      const pipelineRules: MetricRulesForProject | null =
        await loadProjectConfigOrNone<MetricRulesForProject | null>({
          surface: "OTLP metrics",
          what: "metric pipeline rules",
          projectId: projectId,
          load: (): Promise<MetricRulesForProject | null> => {
            return MetricPipelineRuleService.loadRules(projectId);
          },
          none: null,
        });

      /*
       * Single-pass host enrichment across the entire batch.
       *
       * The OTel hostmetrics receiver emits one ResourceMetrics per scraper
       * (cpu, memory, processes, ...) plus one ResourceMetrics per process.
       * The per-resource enrichment that runs inside the main for-loop only
       * sees one scraper's metrics at a time, so memory/process counts can't
       * be combined with osType/hostArch (which live on every resource) into
       * a single coherent UPDATE — and on macOS-sized batches (600+ process
       * resources) we observed the per-resource enrichment failing to reach
       * the cpu/memory/processes scrapers' resources at all.
       *
       * Walk the entire batch once up-front: collect resource attributes
       * from any resource carrying host.name, and collect cached metric
       * stats (cpuCores, totalMemoryBytes, processCount) from whichever
       * scraper's resource exposes them. Then upsert the Host row + write
       * the merged stats in a single DB UPDATE per host.
       */
      try {
        await this.runBatchHostEnrichment({
          projectId,
          resourceMetrics,
        });
      } catch (enrichmentError) {
        logger.warn(
          `Batch host enrichment failed (best-effort): ${enrichmentError instanceof Error ? enrichmentError.message : String(enrichmentError)}`,
        );
      }

      /*
       * What the shipped agent still sends for an XCP-ng pool or a vCenter
       * a probe reads (#11317), tallied as it is left out, and noted once
       * the batch is done.
       */
      const probeReadAgentData: ProbeReadAgentDataBatch =
        new ProbeReadAgentDataBatch(projectId);

      for (const resourceMetric of resourceMetrics) {
        try {
          if (eventLoopBudget.isSpent()) {
            await eventLoopBudget.handBack();
          }
          const resourceAttributes_raw: JSONArray =
            ((resourceMetric["resource"] as JSONObject)?.[
              "attributes"
            ] as JSONArray) || [];

          /*
           * The agent's data for a pool or a vCenter a probe reads: left
           * out whole - no row, no heartbeat, no label, nothing folded into
           * the inventory - counted, and said on its feed once a day
           * (ProbeReadAgentData). One source per pool, so a forgotten agent
           * never doubles a series.
           */
          if (
            await probeReadAgentData.leavesOut(resourceMetric as JSONObject)
          ) {
            continue;
          }

          /*
           * Canonicalise cloud.platform on the wire shape before the
           * auto-discovery gates read it and before it is flattened onto
           * every row — see OtelIngestBaseService.normalizeCloudPlatformAttribute.
           */
          this.normalizeCloudPlatformAttribute(resourceAttributes_raw);
          this.stampServerlessFunctionNameAttribute(resourceAttributes_raw);

          /*
           * A pod's volume named the semantic conventions way
           * (k8s.pod.volume.*, #10055), under the names every reader of a
           * volume's identity and usage reads, once: before the claim is
           * named and the rows are built (KubernetesPodVolumeNames).
           */
          fileKubernetesPodVolumeUnderReceiverNames(resourceMetric);
          /*
           * A Docker Swarm task's labels sent as container.label.<key> by
           * docker_stats' container_labels_to_resource_attributes (#13272),
           * under docker.swarm.service.name and docker.swarm.node.id when not
           * already stamped by the agent's transform processor.
           */
          fileDockerSwarmTaskLabelsUnderSwarmNames(resourceMetric);

          /*
           * A PVE native push describes one node's node, guest or storage
           * status per request, so the Proxmox cluster counts are
           * recounted from the stored inventory rather than this block.
           */
          const proxmoxNativePush: boolean = isProxmoxNativePushResource(
            resourceAttributes_raw,
          );

          // Producer-declared entities (authoritative when present).
          const resourceEntityRefs: Array<ResourceEntityRef> =
            OtelPayloadDecoder.getEntityRefsFromResource(
              resourceMetric["resource"] as JSONObject | undefined,
            );

          const scopeMetricsForScan: JSONArray =
            (resourceMetric["scopeMetrics"] as JSONArray) || [];

          /*
           * A collector-contrib DB receiver names itself in its scope
           * (`.../receiver/postgresqlreceiver`); that engine is the hint
           * the database gate needs to accept a receiver batch that
           * carries no explicit `db.system.name`.
           */
          const databaseReceiverSystemHint: string | null =
            this.getDatabaseReceiverSystemHintFromScopes(scopeMetricsForScan);

          /*
           * Auto-discover Kubernetes cluster, Docker host, Proxmox
           * cluster, VMware vCenter, Ceph cluster, storage array and
           * database server from
           * resource attributes. The lookups are independent — they read
           * different attributes and don't share state — so issue them
           * concurrently to collapse per-resource latency.
           * autoDiscoverHost still has to wait below because it
           * consumes the first two ids.
           */
          const [
            kubernetesClusterId,
            dockerHostId,
            podmanHostId,
            proxmoxClusterId,
            openStackCloudId,
            vmwareVCenterId,
            cephClusterId,
            storageArrayId,
            xcpNgPoolId,
            dockerSwarmClusterId,
            iotFleetId,
            databaseServerId,
          ]: [
            ObjectID | null,
            ObjectID | null,
            ObjectID | null,
            ObjectID | null,
            ObjectID | null,
            ObjectID | null,
            ObjectID | null,
            ObjectID | null,
            ObjectID | null,
            ObjectID | null,
            ObjectID | null,
            ObjectID | null,
          ] = await Promise.all([
            this.autoDiscoverKubernetesCluster({
              projectId,
              attributes: resourceAttributes_raw,
            }),
            this.autoDiscoverDockerHost({
              projectId,
              attributes: resourceAttributes_raw,
            }),
            this.autoDiscoverPodmanHost({
              projectId,
              attributes: resourceAttributes_raw,
            }),
            this.autoDiscoverProxmoxCluster({
              projectId,
              attributes: resourceAttributes_raw,
            }),
            this.autoDiscoverOpenStackCloud({
              projectId,
              attributes: resourceAttributes_raw,
            }),
            this.autoDiscoverVMwareVCenter({
              projectId,
              attributes: resourceAttributes_raw,
            }),
            this.autoDiscoverCephCluster({
              projectId,
              attributes: resourceAttributes_raw,
            }),
            this.autoDiscoverStorageArray({
              projectId,
              attributes: resourceAttributes_raw,
            }),
            this.autoDiscoverXcpNgPool({
              projectId,
              attributes: resourceAttributes_raw,
            }),
            this.autoDiscoverDockerSwarmCluster({
              projectId,
              attributes: resourceAttributes_raw,
            }),
            this.autoDiscoverIoTFleet({
              projectId,
              attributes: resourceAttributes_raw,
            }),
            this.autoDiscoverDatabaseServer({
              projectId,
              attributes: resourceAttributes_raw,
              receiverSystemHint: databaseReceiverSystemHint,
            }),
          ]);

          /*
           * A generic ephemeral volume's usage names its claim, as the
           * receiver names any other claim's volume, before its rows are
           * built (KubernetesEphemeralVolumeClaims): a pod's `ephemeral:`
           * volume is the claim `<pod>-<volume>` it owns. A claim the series
           * names is taken as it came, and a volume typed `ephemeral` needs
           * no lookup; only a volume the receiver left unlabelled reads the
           * cluster's claims.
           */
          if (kubernetesClusterId) {
            try {
              await KubernetesEphemeralVolumeClaims.nameClaim({
                projectId,
                kubernetesClusterId,
                attributes: resourceAttributes_raw,
              });
            } catch (err) {
              logger.warn(
                `Naming an ephemeral volume's claim failed (best-effort): ${err instanceof Error ? err.message : String(err)}`,
              );
            }
          }

          /*
           * The platform this resource's agent declared, normalized. It picks
           * the extractor of a platform whose metric names carry no vendor
           * prefix (StorageArrayExtractors.resolve), and is the flush's
           * fallback for a platform OneUptime has no extractor for.
           */
          const storageArrayDeclaredSystem: string | null = storageArrayId
            ? this.getDeclaredStorageSystemFromAttributes(
                resourceAttributes_raw,
              )
            : null;
          if (storageArrayId && storageArrayDeclaredSystem) {
            storageArrayDeclaredSystems.set(
              storageArrayId.toString(),
              storageArrayDeclaredSystem,
            );
          }

          /*
           * An XCP-ng pool's block is normalized before its rows are built
           * (XcpNgSeriesNormalizer: any rate typed as a counter as a gauge,
           * the xcp_ng.scope / xcp_ng.id stamps, and the derived health
           * series), so the agent's blocks and a probe's (#10996) are stored
           * alike. What Xen Orchestra called the pool waits for the flush.
           */
          if (xcpNgPoolId) {
            const xcpNgPoolIdentifier: string | null =
              this.getXcpNgPoolIdentifierFromAttributes(resourceAttributes_raw);
            if (xcpNgPoolIdentifier) {
              await XcpNgSeriesIngest.normalizeEnvelope({
                projectId,
                xcpNgPoolId,
                poolIdentifier: xcpNgPoolIdentifier,
                envelope: resourceMetric as JSONObject,
              });
            }
            /*
             * One pool can arrive as several blocks of a batch (the agent
             * groups its series by pool_id and pool_name, and a series
             * without a name makes a block of its own): a name any block
             * carried is kept.
             */
            const earlierNames:
              | { reportedName: string | null; xenOrchestraName: string | null }
              | undefined = xcpNgReportedNames.get(xcpNgPoolId.toString());
            xcpNgReportedNames.set(xcpNgPoolId.toString(), {
              reportedName:
                this.getXcpNgPoolNameFromAttributes(resourceAttributes_raw) ||
                earlierNames?.reportedName ||
                null,
              xenOrchestraName:
                this.getXenOrchestraNameFromAttributes(
                  resourceAttributes_raw,
                ) ||
                earlierNames?.xenOrchestraName ||
                null,
            });
          }

          // What a database's engine reports, as its alert templates read it.
          if (databaseServerId) {
            this.bufferDatabaseEngineReadings({
              buffer: databaseEngineReadingsBuffer,
              databaseServerId: databaseServerId,
              resourceAttributes: resourceAttributes_raw,
              scopeMetrics: scopeMetricsForScan,
            });
          }

          /*
           * A native-push node's own status push also reports the
           * siblings that have stopped reporting (pve_up = 0), so Node
           * Offline and Quorum at Risk see dead nodes as they do on the
           * agent path. Appended before the rows are built, so the
           * reports ride the same routing, retention and pipeline rules.
           */
          if (proxmoxNativePush && proxmoxClusterId) {
            await this.appendProxmoxSilentNodeReports({
              projectId,
              proxmoxClusterId,
              resourceMetric: resourceMetric as JSONObject,
              reports: proxmoxSilentNodeReports,
            });
          }

          /*
           * What libvirt's or Ceilometer's exporter says about an instance, in the one shape
           * the pages and templates read, appended before the rows are built for the same
           * reason as above.
           */
          if (openStackCloudId) {
            await OpenStackInstanceMetricsIngest.normalizeEnvelope({
              projectId,
              openStackCloudId,
              envelope: resourceMetric as JSONObject,
            });
          }

          // Past a stated size a cloud keeps its rows and counts, and no series per instance.
          const openStackSummary: OpenStackSummaryChoice | null =
            openStackCloudId
              ? await OpenStackSummaryMode.readChoice(openStackCloudId)
              : null;

          /*
           * The same pure gate autoDiscoverDatabaseServer ran: it names the
           * rows, and its endpoint keys them when no row claimed the batch
           * by id — even when no row exists for it (a LOCAL-scope
           * endpoint). The resolved row's key is added by the resolver.
           */
          const databaseServerResource: DatabaseServerResourceResolution | null =
            this.resolveDatabaseServerResource({
              attributes: resourceAttributes_raw,
              receiverSystemHint: databaseReceiverSystemHint,
            });
          const databaseServerName: string | null =
            this.getDatabaseServerDisplayName(databaseServerResource);

          /*
           * VMware identity lives in the RESOURCE attributes (one OTLP
           * resource per vSphere object), so resolve the unprefixed
           * attribute map once per resource block rather than once per
           * datapoint. null when this block is not a vCenter batch.
           */
          const vmwareResourceAttributes: Record<string, unknown> | null =
            vmwareVCenterId
              ? toVMwareResourceAttributeMap(resourceAttributes_raw)
              : null;

          /*
           * Generic Host auto-discovery. Pre-scan the resource's
           * scopeMetrics to detect host-level signal (system.* /
           * process.*) and capture cached stats (cpuCores,
           * totalMemoryBytes, processCount) — collapses everything
           * into a single Host upsert per resource batch.
           */
          const hostInfraStats: {
            hasInfraSignal: boolean;
            cpuCores?: number;
            totalMemoryBytes?: number;
            processCount?: number;
          } = this.scanHostInfraStatsFromMetrics(scopeMetricsForScan);

          /*
           * A resource block that ITSELF also carries host metrics
           * (system.* / process.*) is a host agent's: the Host is still
           * discovered and stays primary, and the database only gets its
           * keys and stamp. Otherwise the database IS the resource — the
           * Host gate refuses and the database routes the rows. Note the
           * exemption is per block: every collector receiver emits its own
           * ResourceMetrics, so a DB receiver sharing a pipeline with
           * hostmetrics is still a block of its own, and the database's.
           */
          const primaryDatabaseServerId: ObjectID | null =
            hostInfraStats.hasInfraSignal ? null : databaseServerId;

          const hostId: ObjectID | null = await this.autoDiscoverHost({
            projectId,
            attributes: resourceAttributes_raw,
            hasInfraSignal: hostInfraStats.hasInfraSignal,
            dockerHostId,
            podmanHostId,
            kubernetesClusterId,
            databaseServerId: primaryDatabaseServerId,
            cpuCores: hostInfraStats.cpuCores,
            totalMemoryBytes: hostInfraStats.totalMemoryBytes,
            processCount: hostInfraStats.processCount,
          });

          const serverlessFunctionId: ObjectID | null =
            await this.autoDiscoverServerless({
              projectId,
              attributes: resourceAttributes_raw,
            });

          const cloudResourceId: ObjectID | null =
            await this.autoDiscoverCloudResource({
              projectId,
              attributes: resourceAttributes_raw,
              signal: CloudAppTelemetrySignal.Metrics,
            });

          const rumApplicationId: ObjectID | null = await this.autoDiscoverRum({
            projectId,
            attributes: resourceAttributes_raw,
            signal: RumTelemetrySignal.Metrics,
          });

          const serviceMetadata: TelemetryServiceMetadata =
            await this.resolveTelemetryResource({
              req,
              attributes: resourceAttributes_raw,
              projectId,
              hostId,
              dockerHostId,
              podmanHostId,
              kubernetesClusterId,
              proxmoxClusterId,
              openStackCloudId,
              vmwareVCenterId,
              cephClusterId,
              storageArrayId,
              xcpNgPoolId,
              dockerSwarmClusterId,
              serverlessFunctionId,
              cloudResourceId,
              rumApplicationId,
              databaseServerId: primaryDatabaseServerId,
              databaseServerName,
              stampedDatabaseServerId: databaseServerId,
              databaseServerEndpoint: this.getDatabaseEndpointForEntityKey({
                resolution: databaseServerResource,
                databaseServerId,
              }),
              entityRefs: resourceEntityRefs,
            });
          const serviceName: string = serviceMetadata.serviceName;

          serviceDictionary[serviceName] = serviceMetadata;

          /*
           * Whose telemetry this resource is (TelemetryIngestAttribution,
           * #6355, #6386): its share of the batch's usage, and its team's or
           * label's budget. A used-up budget drops its records here.
           */
          if (
            attribution &&
            !(await attribution.admitResource({
              primaryEntityId: serviceMetadata.primaryEntityId!,
              primaryEntityType: serviceMetadata.primaryEntityType,
              name: serviceName,
              records: countOtlpMetricPoints(resourceMetric),
            }))
          ) {
            budgetMeter?.recordDroppedRows();
            continue;
          }

          const stampHostName: string | null =
            OtelIngestBaseService.getStringAttribute(
              resourceAttributes_raw,
              "host.name",
            );
          const stampClusterName: string | null =
            OtelIngestBaseService.getClusterNameFromAttributes(
              resourceAttributes_raw,
            );

          const resourceAttributes: Dictionary<
            AttributeType | Array<AttributeType>
          > = {
            ...(serviceMetadata.primaryEntityType === ServiceType.OpenTelemetry
              ? TelemetryUtil.getAttributesForServiceIdAndServiceName({
                  serviceId: serviceMetadata.primaryEntityId!,
                  serviceName: serviceName,
                })
              : {}),
            ...(hostId && stampHostName
              ? TelemetryUtil.getAttributesForHostIdAndHostName({
                  hostId,
                  hostName: stampHostName,
                })
              : {}),
            ...(dockerHostId && stampHostName
              ? TelemetryUtil.getAttributesForDockerHostIdAndHostName({
                  dockerHostId,
                  hostName: stampHostName,
                })
              : {}),
            ...(podmanHostId && stampHostName
              ? TelemetryUtil.getAttributesForPodmanHostIdAndHostName({
                  podmanHostId,
                  hostName: stampHostName,
                })
              : {}),
            ...(kubernetesClusterId && stampClusterName
              ? TelemetryUtil.getAttributesForKubernetesClusterIdAndName({
                  kubernetesClusterId,
                  clusterName: stampClusterName,
                })
              : {}),
            ...(databaseServerId
              ? TelemetryUtil.getAttributesForDatabaseServerIdAndName({
                  databaseServerId,
                  databaseServerName:
                    databaseServerName || this.DATABASE_SERVER_FALLBACK_NAME,
                })
              : {}),
            ...TelemetryUtil.getAttributes({
              items: resourceAttributes_raw,
              prefixKeysWithString: "resource",
            }),
          };

          /*
           * A VM's or a resource pool's block: what its swap rates, written
           * as OneUptime's own metrics after the flush, are stored under -
           * the same attributes and resource as the block's own (#11468).
           */
          if (vmwareVCenterId && vmwareResourceAttributes) {
            VMwareSwapRateMetrics.rememberRowContext({
              contexts: vmwareSwapRateContexts,
              vcenterIdStr: vmwareVCenterId.toString(),
              vmwareResourceAttributes: vmwareResourceAttributes,
              context: {
                baseAttributes: resourceAttributes,
                serviceMetadata: serviceMetadata,
              },
            });
          }

          /*
           * The calling application's side of `db.client.*` endpoint
           * canonicalization (namespace, cluster), built lazily on this
           * block's first such datapoint.
           */
          const databaseCaller: DatabaseCallerSource = new DatabaseCallerSource(
            resourceAttributes,
          );

          /*
           * A RUM client's datapoints - a browser's or a mobile app's, and
           * everything a Browser or Mobile key writes, stamped as one
           * (PinRumClientResource, #10539) - name no cloud resource. A
           * cloud-monitoring receiver names its resources on each datapoint,
           * not the resource, so the resource allowlist cannot stop a key
           * copied out of a page or an app from sending a datapoint with an
           * `azuremonitor.resource_id`; this does, before discovery reads it.
           */
          const mayNameCloudResources: boolean = !this.getRumClientType(
            resourceAttributes_raw,
          );

          /*
           * Synthetic per-host heartbeat. Lets users alert on "host went
           * silent" by querying `count(oneuptime.host.heartbeat) > 0`
           * over a window instead of relying on the presence of a
           * specific scraper metric. Dedup per host within this batch
           * (hostmetrics emits one ResourceMetrics per scraper) — the
           * agent's scrape interval (typically 30-60s) naturally rate-
           * limits subsequent batches.
           *
           * Not for a database's engine block: its host.name is the
           * collector's machine (or, for the sqlserver / oracledb
           * receivers, the database server's own name), so a heartbeat
           * would be charted on the database's Metrics tab and keep a
           * same-named Host looking up after its own agent died. The name
           * is not marked as heartbeated either, so a hostmetrics block for
           * the same host later in this payload still emits the Host's.
           */
          const heartbeatHostName: string | null =
            OtelIngestBaseService.getHostNameFromAttributes(
              resourceAttributes_raw,
            );
          if (
            heartbeatHostName &&
            !primaryDatabaseServerId &&
            !hostHeartbeatHostNames.has(heartbeatHostName)
          ) {
            hostHeartbeatHostNames.add(heartbeatHostName);
            const heartbeatMetricName: string = "oneuptime.host.heartbeat";
            metricCatalog.addMetric({
              name: heartbeatMetricName,
              description:
                "Synthetic heartbeat emitted by OneUptime each time the host's OTel collector ships a metric batch. Use `count > 0` over a window to detect host up/down.",
              unit: "1",
              serviceMetadata,
            });
            /*
             * Stamp the heartbeat with the host's newest datapoint
             * timestamp in this payload, not the ingest wall clock.
             * Ingestion is queued (HTTP -> Redis -> worker), so
             * wall-clock stamping shifts heartbeats into whatever
             * minute the worker happened to drain the job in — two
             * batches draining in one minute leave the previous minute
             * empty, which the availability charts render as phantom
             * downtime while every real metric (which keeps its scrape
             * timestamp) looks perfectly continuous. Using the scrape
             * time keeps the heartbeat on the same timeline as the
             * metrics it vouches for.
             *
             * Clamped on both sides by when the batch ARRIVED - the
             * ingest endpoint's stamp on the queued job, not the
             * worker's clock: a batch cannot have been scraped after it
             * arrived (future-skewed host clocks, batches with no
             * datapoints), and backdating is floored at
             * HEARTBEAT_MAX_BACKDATE_MS - anything older means a
             * behind-skewed host clock or a collector resending what it
             * queued, and an unbounded backdate would paint a permanent
             * false "down" tail on the charts (the trailing buckets
             * would never receive a heartbeat). A floored stamp lands in
             * the newest evaluable Minute bucket, proving it up; the
             * single bucket between it and the chart's unevaluable
             * trailing shadow is rescued by the Minute-grid bridge — see
             * the invariant documented on HEARTBEAT_MAX_BACKDATE_MS.
             *
             * Arrival, not processing, because the queue can run minutes
             * behind (after a restart it drains everything that waited):
             * clamped to the worker's clock, a drained backlog's
             * heartbeats all piled into its last two minutes and left the
             * minutes before them empty - a permanent false "down" for
             * every host, caused by OneUptime's own backlog (issue
             * #2825).
             */
            const arrivalUnixNano: number =
              OtelMetricsIngestService.getBatchArrivalUnixNano(
                (req as TelemetryRequest).receivedAt,
              );
            const maxBackdateNano: number =
              HEARTBEAT_MAX_BACKDATE_MS * 1_000_000;
            const maxDatapointTimeUnixNano: number | null =
              hostMaxDatapointTimeNano.get(heartbeatHostName) ?? null;
            const heartbeatTimeNano: string = Math.trunc(
              maxDatapointTimeUnixNano !== null
                ? Math.max(
                    Math.min(maxDatapointTimeUnixNano, arrivalUnixNano),
                    arrivalUnixNano - maxBackdateNano,
                  )
                : arrivalUnixNano,
            ).toString();
            const heartbeatRow: JSONObject = this.buildMetricRow({
              datapoint: {
                timeUnixNano: heartbeatTimeNano,
                asInt: 1,
              },
              baseAttributes: resourceAttributes,
              projectId: projectId,
              primaryEntityId: serviceMetadata.primaryEntityId!,
              serviceName: serviceName,
              metricName: heartbeatMetricName,
              metricPointType: MetricPointType.Gauge,
              serviceMetadata: serviceMetadata,
            });
            dbMetrics.push(heartbeatRow);
            budgetMeter?.recordRow({
              tableName: AnalyticsTableName.Metric,
              row: heartbeatRow,
            });
            totalMetricsProcessed++;
          }

          const scopeMetrics: JSONArray = resourceMetric[
            "scopeMetrics"
          ] as JSONArray;

          if (!scopeMetrics || !Array.isArray(scopeMetrics)) {
            logger.warn(
              "Invalid scopeMetrics format, skipping resource metric",
            );
            continue;
          }

          for (const scopeMetric of scopeMetrics) {
            try {
              if (eventLoopBudget.isSpent()) {
                await eventLoopBudget.handBack();
              }
              const metrics: JSONArray = scopeMetric["metrics"] as JSONArray;

              if (!metrics || !Array.isArray(metrics)) {
                logger.warn("Invalid metrics format, skipping scope metric");
                continue;
              }

              /*
               * The scope envelope is invariant for every metric (and
               * datapoint) under this scopeMetric, so its `scope.`-prefixed
               * key map is built once here instead of once per metric.
               * Merged LAST into each metric's attribute map below, which
               * preserves the historical precedence: scope keys overwrite
               * resource and metric attributes on collision.
               */
              const prefixedScopeAttributes: Dictionary<
                AttributeType | Array<AttributeType>
              > = TelemetryUtil.getPrefixedScopeAttributes(
                scopeMetric["scope"] as JSONObject | undefined,
              );

              /*
               * The instrumentation scope's name: for a collector receiver,
               * its Go module path. It tells the container stats receivers'
               * percents, which they declare "1", from the metrics of the
               * same name other producers send (see metricUnit below).
               */
              const scopeName: string | undefined = this.readScopeName(
                scopeMetric["scope"],
              );

              for (const metric of metrics) {
                try {
                  if (eventLoopBudget.isSpent()) {
                    await eventLoopBudget.handBack();
                  }
                  const metricName: string = (metric["name"] || "")
                    .toString()
                    .toLowerCase();

                  /*
                   * Names under the session replay prefix belong to
                   * OneUptime's budget sweep: its series open incidents
                   * through the RUM alert templates and are left out of
                   * telemetry billing by name. A browser batch is keyed to
                   * its RUM application exactly like the sweep's rows, so a
                   * point any page sent under one of these names could fire
                   * the customer's budget alerts, and would be stored
                   * unbilled. Refused before the catalog too, so a sent
                   * unit or description cannot overwrite the registered
                   * one. Nothing wider than this prefix is reserved.
                   */
                  if (
                    SessionReplayBudgetMetricTypeUtil.isReservedMetricName(
                      metricName,
                    )
                  ) {
                    logger.debug(
                      `Dropped metric "${metricName}" for project ${projectId.toString()}: names starting with "${SESSION_REPLAY_METRIC_NAME_PREFIX}" are reserved for OneUptime's session replay budget metrics.`,
                    );
                    budgetMeter?.recordDroppedRows();
                    continue;
                  }

                  /*
                   * And the per-minute product analytics counts the event
                   * pipeline writes (issue #6444): they back the
                   * application's event charts and monitors and are left
                   * out of billing by name, so no sender may write one.
                   */
                  if (isProductAnalyticsDerivedMetricName(metricName)) {
                    logger.debug(
                      `Dropped metric "${metricName}" for project ${projectId.toString()}: names starting with "${PRODUCT_ANALYTICS_DERIVED_METRIC_PREFIX}" are reserved for OneUptime's product analytics event counts.`,
                    );
                    budgetMeter?.recordDroppedRows();
                    continue;
                  }

                  /*
                   * And the Kubernetes cost metrics the cost ingest writes
                   * from a cluster's allocations (#9548): they are left out
                   * of billing by name, so no sender may write one.
                   */
                  if (isKubernetesCostMetricName(metricName)) {
                    logger.debug(
                      `Dropped metric "${metricName}" for project ${projectId.toString()}: names starting with "${KUBERNETES_COST_METRIC_NAME_PREFIX}" are reserved for OneUptime's Kubernetes cost metrics.`,
                    );
                    budgetMeter?.recordDroppedRows();
                    continue;
                  }

                  /*
                   * And the VMware swap rates the VMware flush writes from
                   * what a vCenter sent (#11468): they back the VM Memory
                   * Swapping alert and are left out of billing by name, so
                   * no sender may write one.
                   */
                  if (isVMwareSwapRateMetricName(metricName)) {
                    logger.debug(
                      `Dropped metric "${metricName}" for project ${projectId.toString()}: names starting with "${VMWARE_SWAP_RATE_METRIC_NAME_PREFIX}" are reserved for OneUptime's VMware swap rate metrics.`,
                    );
                    budgetMeter?.recordDroppedRows();
                    continue;
                  }

                  /*
                   * Likewise the ingestion budget sweep's readings: they
                   * open budget incidents and are left out of usage and
                   * billing by name, so no sender may write one.
                   */
                  if (
                    TelemetryIngestionBudgetMetricTypeUtil.isReservedMetricName(
                      metricName,
                    )
                  ) {
                    logger.debug(
                      `Dropped metric "${metricName}" for project ${projectId.toString()}: names starting with "${TELEMETRY_INGESTION_BUDGET_METRIC_NAME_PREFIX}" are reserved for OneUptime's telemetry ingestion budget metrics.`,
                    );
                    budgetMeter?.recordDroppedRows();
                    continue;
                  }

                  /*
                   * And the usage sweep's readings (#6355): they are left
                   * out of usage and billing by name, so no sender may
                   * write one.
                   */
                  if (
                    TelemetryUsageMetricTypeUtil.isReservedMetricName(
                      metricName,
                    )
                  ) {
                    logger.debug(
                      `Dropped metric "${metricName}" for project ${projectId.toString()}: names starting with "${TELEMETRY_USAGE_METRIC_NAME_PREFIX}" are reserved for OneUptime's telemetry usage metrics.`,
                    );
                    budgetMeter?.recordDroppedRows();
                    continue;
                  }

                  const metricDescription: string = metric[
                    "description"
                  ] as string;
                  /*
                   * The unit the values are in. The same as declared, except
                   * for the docker_stats and podman_stats receivers'
                   * percents (container.cpu.utilization,
                   * container.memory.percent, ...): they send 0-100 but
                   * declare "1", a 0-1 fraction, which every chart, monitor
                   * and container row read as 100 times too much. Recorded as
                   * "%" in the metric catalog and read as "%" by the
                   * container snapshots below. A storage platform whose
                   * exporter declares no units (NetApp Harvest) has them
                   * recorded from its own unit rules
                   * (StorageArrayMetricUnitUtil): a latency in microseconds
                   * then charts and compares as one.
                   */
                  const metricUnit: string =
                    StorageArrayMetricUnitUtil.getStoredUnit({
                      metricName: metricName,
                      declaredUnit: ContainerStatsPercentUnit.getStoredUnit({
                        scopeName: scopeName,
                        metricName: metricName,
                        declaredUnit: metric["unit"] as string | undefined,
                      }),
                    }) as string;

                  metricCatalog.addMetric({
                    name: metricName,
                    description: metricDescription,
                    unit: metricUnit,
                    serviceMetadata,
                  });

                  /*
                   * The per-metric invariant attribute base: every datapoint
                   * of this metric copies it once (in buildMetricRow /
                   * buildMetricEvaluationRow) and layers its own few
                   * datapoint attributes on top. One merge of ordered
                   * sources reproduces the historical spread + scope loop
                   * exactly — same key-collision winners (resource <
                   * metric attributes < scope.*) and same key insertion
                   * order — while the scope prefixing itself now happens
                   * once per scopeMetric (see above) instead of per metric.
                   * mergeOwnValues merges by spread, keeping an attribute
                   * named __proto__ as a key (#6086).
                   */
                  const metricAttributes: Dictionary<
                    AttributeType | Array<AttributeType>
                  > = mergeOwnValues<AttributeType | Array<AttributeType>>(
                    resourceAttributes,
                    TelemetryUtil.getAttributes({
                      items: (metric["attributes"] as JSONArray) || [],
                      prefixKeysWithString: "",
                    }),
                    prefixedScopeAttributes,
                  );

                  /*
                   * Detect which of the five OTLP metric data shapes this
                   * point uses. The proto's `oneof data` ensures only one
                   * of these fields is populated. Anything else (a malformed
                   * row, or a future metric type we don't yet model) falls
                   * through to the warn branch below.
                   */
                  const metricTypeWrapper: JSONObject | undefined =
                    (metric["sum"] as JSONObject | undefined) ||
                    (metric["gauge"] as JSONObject | undefined) ||
                    (metric["histogram"] as JSONObject | undefined) ||
                    (metric["exponentialHistogram"] as
                      | JSONObject
                      | undefined) ||
                    (metric["summary"] as JSONObject | undefined);

                  const dataPoints: JSONArray | undefined = metricTypeWrapper?.[
                    "dataPoints"
                  ] as JSONArray | undefined;

                  if (dataPoints && Array.isArray(dataPoints)) {
                    const aggregationTemporality:
                      | OtelAggregationTemporality
                      | undefined = this.normalizeAggregationTemporality(
                      metricTypeWrapper?.["aggregationTemporality"],
                    );

                    const isMonotonic: boolean | undefined =
                      metricTypeWrapper?.["isMonotonic"] as boolean | undefined;

                    /*
                     * Denormalize counter semantics onto the MetricType
                     * catalog entry so the browser (which only reads the
                     * Postgres catalog) can auto-suggest rate views for
                     * cumulative monotonic counters.
                     *
                     * The catalog's own entry only: a plain read of a
                     * metric named __proto__ found the prototype every
                     * object shares, and these writes then gave every
                     * object of the process an aggregationTemporality and
                     * an isMonotonic.
                     */
                    const cataloguedMetricType: MetricType | undefined =
                      metricName
                        ? readOwnValue(metricNameServiceNameMap, metricName)
                        : undefined;

                    if (cataloguedMetricType) {
                      const mappedTemporality: string | null =
                        this.mapAggregationTemporality(aggregationTemporality);
                      if (mappedTemporality) {
                        cataloguedMetricType.aggregationTemporality =
                          mappedTemporality as AggregationTemporality;
                      }
                      if (typeof isMonotonic === "boolean") {
                        cataloguedMetricType.isMonotonic = isMonotonic;
                      }
                    }

                    const metricPointType: MetricPointType = metric["sum"]
                      ? MetricPointType.Sum
                      : metric["gauge"]
                        ? MetricPointType.Gauge
                        : metric["histogram"]
                          ? MetricPointType.Histogram
                          : metric["exponentialHistogram"]
                            ? MetricPointType.ExponentialHistogram
                            : MetricPointType.Summary;

                    /*
                     * Sorted once per metric, not per datapoint. Every
                     * datapoint's stored `attributeKeys` used to be
                     * `Object.keys(attributes).sort()` over the FULL merged
                     * map — an O(N log N) sort of ~100 keys repeated for
                     * every datapoint even though only the handful of
                     * datapoint-level keys vary. Each datapoint now merges
                     * its own (tiny, sorted) key list into this pre-sorted
                     * base (see TelemetryUtil.mergeAttributeKeysWithSortedBase),
                     * which provably yields the identical sorted key list.
                     * Metrics keeps the sorted order — unlike the logs/traces
                     * attributeKeys columns, the metric pipeline rule engine
                     * rebuilds this list SORTED after attribute-mutating
                     * rules, so an unsorted initial list would make
                     * rule-touched and untouched rows disagree on order.
                     */
                    const sortedBaseAttributeKeys: Array<string> =
                      Object.keys(metricAttributes).sort();

                    for (const datapoint of dataPoints) {
                      try {
                        /*
                         * A single metric can carry tens of thousands of
                         * datapoints: the batch's budget is asked before
                         * each, so this transform doesn't starve the health
                         * probes.
                         */
                        if (eventLoopBudget.isSpent()) {
                          await eventLoopBudget.handBack();
                        }
                        /*
                         * Mirror the latest CPU / memory point of a small
                         * allow-list of metrics into the Postgres snapshot
                         * table. Cheap fast-path: a Set.has check, then a
                         * few attribute reads. Pipeline rules below don't
                         * affect this — snapshots reflect actual cluster
                         * state regardless of long-term storage choices.
                         */
                        if (
                          kubernetesClusterId &&
                          K8S_SNAPSHOT_METRIC_NAMES.has(metricName)
                        ) {
                          this.bufferKubernetesSnapshotMetric({
                            clusterIdStr: kubernetesClusterId.toString(),
                            metricName,
                            metricUnit,
                            datapoint: datapoint as JSONObject,
                            metricAttributes,
                            resourceBuffer: k8sResourceMetricsBuffer,
                            containerBuffer: k8sContainerMetricsBuffer,
                            volumeClaimBuffer: k8sVolumeClaimMetricsBuffer,
                            nodeFilesystemBuffer: k8sNodeFilesystemBuffer,
                          });
                        }

                        if (
                          dockerHostId &&
                          DOCKER_SNAPSHOT_METRIC_NAMES.has(metricName)
                        ) {
                          this.bufferDockerSnapshotMetric({
                            hostIdStr: dockerHostId.toString(),
                            metricName,
                            metricUnit,
                            datapoint: datapoint as JSONObject,
                            metricAttributes,
                            buffer: dockerContainerMetricsBuffer,
                          });
                        }

                        if (
                          dockerSwarmClusterId &&
                          DOCKER_SWARM_TASK_METRIC_NAMES.has(metricName)
                        ) {
                          this.bufferDockerSwarmTaskMetric({
                            clusterIdStr: dockerSwarmClusterId.toString(),
                            metricName,
                            metricUnit,
                            datapoint: datapoint as JSONObject,
                            metricAttributes,
                            buffer: dockerSwarmTaskMetricsBuffer,
                          });
                        }

                        if (
                          podmanHostId &&
                          PODMAN_SNAPSHOT_METRIC_NAMES.has(metricName)
                        ) {
                          this.bufferPodmanSnapshotMetric({
                            hostIdStr: podmanHostId.toString(),
                            metricName,
                            metricUnit,
                            datapoint: datapoint as JSONObject,
                            metricAttributes,
                            buffer: podmanContainerMetricsBuffer,
                          });
                        }

                        if (
                          cloudResourceId &&
                          CLOUD_SNAPSHOT_METRIC_NAMES.has(metricName)
                        ) {
                          this.bufferCloudResourceSnapshotMetric({
                            cloudResourceIdStr: cloudResourceId.toString(),
                            metricName,
                            metricUnit,
                            datapoint: datapoint as JSONObject,
                            metricAttributes,
                            buffer: cloudResourceInstanceMetricsBuffer,
                          });
                        }

                        /*
                         * Proxmox / Ceph identity lives in datapoint
                         * labels (prometheus receiver), not resource
                         * attributes — the buffer functions read the
                         * raw datapoint attribute array directly.
                         */
                        /*
                         * Reports about silent siblings never reach the
                         * inventory fold: they must not refresh the
                         * silent node's lastSeenAt (the flush marks it
                         * Offline instead).
                         */
                        if (
                          proxmoxClusterId &&
                          PVE_SNAPSHOT_METRIC_NAMES.has(metricName) &&
                          !isProxmoxSiblingReportScope(scopeMetric)
                        ) {
                          bufferProxmoxSnapshotMetric({
                            clusterIdStr: proxmoxClusterId.toString(),
                            metricName,
                            datapoint: datapoint as JSONObject,
                            resourceBuffer: proxmoxResourceMetricsBuffer,
                            clusterBuffer: proxmoxClusterSnapshotBuffer,
                            countsFromInventory: proxmoxNativePush,
                          });
                        }

                        if (
                          openStackCloudId &&
                          isOpenStackSnapshotDatapoint({
                            metricName,
                            datapoint: datapoint as JSONObject,
                          })
                        ) {
                          const cloudIdStr: string =
                            openStackCloudId.toString();
                          let cloudBuffer:
                            | Map<string, OpenStackResourceBufferEntry>
                            | undefined =
                            openStackResourceBuffer.get(cloudIdStr);
                          if (!cloudBuffer) {
                            cloudBuffer = new Map();
                            openStackResourceBuffer.set(
                              cloudIdStr,
                              cloudBuffer,
                            );
                          }
                          bufferOpenStackSnapshotMetric({
                            metricName,
                            datapoint: datapoint as JSONObject,
                            buffer: cloudBuffer,
                          });
                        }

                        if (
                          openStackCloudId &&
                          isOpenStackOptionalServiceScrapeDatapoint({
                            metricName,
                            datapoint: datapoint as JSONObject,
                          })
                        ) {
                          const cloudIdStr: string =
                            openStackCloudId.toString();
                          let cloudScrapes:
                            | Map<string, OpenStackOptionalServiceScrape>
                            | undefined =
                            openStackOptionalServiceScrapes.get(cloudIdStr);
                          if (!cloudScrapes) {
                            cloudScrapes = new Map();
                            openStackOptionalServiceScrapes.set(
                              cloudIdStr,
                              cloudScrapes,
                            );
                          }
                          bufferOpenStackOptionalServiceScrape({
                            metricName,
                            datapoint: datapoint as JSONObject,
                            buffer: cloudScrapes,
                          });
                        }

                        if (
                          cephClusterId &&
                          CEPH_SNAPSHOT_METRIC_NAMES.has(metricName)
                        ) {
                          bufferCephSnapshotMetric({
                            clusterIdStr: cephClusterId.toString(),
                            metricName,
                            datapoint: datapoint as JSONObject,
                            resourceBuffer: cephResourceMetricsBuffer,
                            clusterBuffer: cephClusterSnapshotBuffer,
                          });
                        }

                        /*
                         * Storage array identity lives in datapoint
                         * labels too (a volume's or host's name on its
                         * platform's series), so the same raw-datapoint
                         * buffering applies; each platform's extractor
                         * reads its own series.
                         */
                        if (
                          storageArrayId &&
                          isStorageArraySnapshotMetric(metricName)
                        ) {
                          bufferStorageArraySnapshotMetric({
                            arrayIdStr: storageArrayId.toString(),
                            metricName,
                            datapoint: datapoint as JSONObject,
                            resourceBuffer: storageArrayResourceMetricsBuffer,
                            arrayBuffer: storageArraySnapshotBuffer,
                            declaredStorageSystem: storageArrayDeclaredSystem,
                          });
                        }

                        /*
                         * XCP-ng identity lives in Xen Orchestra's
                         * datapoint labels (uuid, sr_uuid, vdi_uuid), the
                         * pool in the resource: the same raw-datapoint
                         * buffering, before the pipeline rules, so the
                         * inventory reflects the pool whatever is stored.
                         */
                        if (xcpNgPoolId && isXcpNgSnapshotMetric(metricName)) {
                          bufferXcpNgSnapshotMetric({
                            poolIdStr: xcpNgPoolId.toString(),
                            metricName,
                            datapoint: datapoint as JSONObject,
                            resourceBuffer: xcpNgResourceBuffer,
                            poolBuffer: xcpNgPoolSnapshotBuffer,
                          });
                        }

                        /*
                         * VMware identity lives in the RESOURCE
                         * attributes (the vcenter receiver emits one
                         * resource per vSphere object); the buffer
                         * function takes the per-block attribute map
                         * plus the datapoint for its fan-out dimensions.
                         * Like Proxmox / Ceph this deliberately runs
                         * BEFORE the pipeline rules: the inventory must
                         * reflect actual vSphere state regardless of
                         * long-term storage choices, and the powered-on
                         * inference reads the complete set of VM series
                         * in the collection — a Drop rule on
                         * vcenter.vm.cpu.* would otherwise flip every
                         * VM to "powered off".
                         */
                        if (
                          vmwareVCenterId &&
                          vmwareResourceAttributes &&
                          VMWARE_SNAPSHOT_METRIC_NAMES.has(metricName)
                        ) {
                          bufferVMwareSnapshotMetric({
                            vcenterIdStr: vmwareVCenterId.toString(),
                            metricName,
                            resourceAttributes: vmwareResourceAttributes,
                            datapoint: datapoint as JSONObject,
                            resourceBuffer: vmwareResourceMetricsBuffer,
                            vcenterBuffer: vmwareVCenterSnapshotBuffer,
                          });
                        }

                        // Its row was folded above. The series is what this may leave out.
                        if (
                          openStackSummary?.isSummaryMode &&
                          !isOpenStackDatapointKept({
                            metricName,
                            datapoint: datapoint as JSONObject,
                            keptProjectIds: openStackSummary.keptProjectIds,
                          })
                        ) {
                          continue;
                        }

                        /*
                         * Build ONLY the fields the pipeline rule engine can
                         * observe: `name`, `attributes`, `attributeKeys`.
                         * MetricPipelineRuleService provably reads and
                         * writes nothing else (its filters check MetricName
                         * or Attribute; its transforms touch name /
                         * attributes / attributeKeys), so the expensive
                         * remainder of the row — timestamp parsing, value /
                         * histogram-bucket / summary-quantile / exemplar
                         * decoding, _id generation and retention resolution
                         * — is deferred to completeMetricRow below and never
                         * runs for a datapoint the rules drop.
                         */
                        const evaluationRow: JSONObject =
                          this.buildMetricEvaluationRow({
                            datapoint: datapoint as JSONObject,
                            baseAttributes: metricAttributes,
                            sortedBaseAttributeKeys: sortedBaseAttributeKeys,
                            metricName: metricName,
                          });

                        /*
                         * Apply user-defined pipeline rules (filter/drop/
                         * rename/redact/sample) before buffering for insert.
                         * null from applyRules means the row was dropped.
                         */
                        const transformed: JSONObject | null = pipelineRules
                          ? MetricPipelineRuleService.applyRules(
                              evaluationRow,
                              serviceMetadata.primaryEntityId,
                              pipelineRules,
                            )
                          : evaluationRow;

                        if (transformed === null) {
                          budgetMeter?.recordDroppedRows();
                          continue;
                        }

                        /*
                         * The name was checked on arrival (above), but a
                         * customer RenameMetric rule sets the row's name
                         * after that, verbatim - not lowercased - so a
                         * rename into the reserved prefix is dropped here,
                         * like any other dropped row. Only a rule can
                         * change the name, so an unchanged one costs a
                         * single comparison per datapoint.
                         */
                        const finalMetricName: JSONValue | undefined =
                          transformed["name"];
                        if (
                          finalMetricName !== metricName &&
                          typeof finalMetricName === "string" &&
                          SessionReplayBudgetMetricTypeUtil.isReservedMetricName(
                            finalMetricName,
                          )
                        ) {
                          logger.debug(
                            `Dropped a "${metricName}" datapoint for project ${projectId.toString()}: a metric pipeline rule renamed it to "${finalMetricName}", and names starting with "${SESSION_REPLAY_METRIC_NAME_PREFIX}" are reserved for OneUptime's session replay budget metrics.`,
                          );
                          budgetMeter?.recordDroppedRows();
                          continue;
                        }

                        if (
                          finalMetricName !== metricName &&
                          typeof finalMetricName === "string" &&
                          isProductAnalyticsDerivedMetricName(finalMetricName)
                        ) {
                          logger.debug(
                            `Dropped a "${metricName}" datapoint for project ${projectId.toString()}: a metric pipeline rule renamed it to "${finalMetricName}", and names starting with "${PRODUCT_ANALYTICS_DERIVED_METRIC_PREFIX}" are reserved for OneUptime's product analytics event counts.`,
                          );
                          budgetMeter?.recordDroppedRows();
                          continue;
                        }

                        if (
                          finalMetricName !== metricName &&
                          typeof finalMetricName === "string" &&
                          isKubernetesCostMetricName(finalMetricName)
                        ) {
                          logger.debug(
                            `Dropped a "${metricName}" datapoint for project ${projectId.toString()}: a metric pipeline rule renamed it to "${finalMetricName}", and names starting with "${KUBERNETES_COST_METRIC_NAME_PREFIX}" are reserved for OneUptime's Kubernetes cost metrics.`,
                          );
                          budgetMeter?.recordDroppedRows();
                          continue;
                        }

                        if (
                          finalMetricName !== metricName &&
                          typeof finalMetricName === "string" &&
                          isVMwareSwapRateMetricName(finalMetricName)
                        ) {
                          logger.debug(
                            `Dropped a "${metricName}" datapoint for project ${projectId.toString()}: a metric pipeline rule renamed it to "${finalMetricName}", and names starting with "${VMWARE_SWAP_RATE_METRIC_NAME_PREFIX}" are reserved for OneUptime's VMware swap rate metrics.`,
                          );
                          budgetMeter?.recordDroppedRows();
                          continue;
                        }

                        if (
                          finalMetricName !== metricName &&
                          typeof finalMetricName === "string" &&
                          TelemetryIngestionBudgetMetricTypeUtil.isReservedMetricName(
                            finalMetricName,
                          )
                        ) {
                          logger.debug(
                            `Dropped a "${metricName}" datapoint for project ${projectId.toString()}: a metric pipeline rule renamed it to "${finalMetricName}", and names starting with "${TELEMETRY_INGESTION_BUDGET_METRIC_NAME_PREFIX}" are reserved for OneUptime's telemetry ingestion budget metrics.`,
                          );
                          budgetMeter?.recordDroppedRows();
                          continue;
                        }

                        if (
                          finalMetricName !== metricName &&
                          typeof finalMetricName === "string" &&
                          TelemetryUsageMetricTypeUtil.isReservedMetricName(
                            finalMetricName,
                          )
                        ) {
                          logger.debug(
                            `Dropped a "${metricName}" datapoint for project ${projectId.toString()}: a metric pipeline rule renamed it to "${finalMetricName}", and names starting with "${TELEMETRY_USAGE_METRIC_NAME_PREFIX}" are reserved for OneUptime's telemetry usage metrics.`,
                          );
                          budgetMeter?.recordDroppedRows();
                          continue;
                        }

                        /*
                         * IoT device identity lives in datapoint labels
                         * (device.id) and resource/datapoint attributes —
                         * the buffer function reads the raw datapoint
                         * attribute array directly. Unlike the snapshot
                         * fast-paths above, this deliberately runs AFTER
                         * the pipeline rules: a datapoint the user drops
                         * must not keep mutating the device inventory.
                         */
                        if (
                          iotFleetId &&
                          IOT_SNAPSHOT_METRIC_NAMES.has(metricName)
                        ) {
                          bufferIoTSnapshotMetric({
                            fleetIdStr: iotFleetId.toString(),
                            metricName,
                            datapoint: datapoint as JSONObject,
                            resourceBuffer: iotResourceMetricsBuffer,
                            fleetBuffer: iotFleetSnapshotBuffer,
                          });
                        }

                        /*
                         * The datapoint survived the rules — now pay for the
                         * full row. The transformed evaluation row carries
                         * the (possibly renamed) name and (possibly mutated)
                         * attributes/attributeKeys; completeMetricRow slots
                         * them into the same field positions the one-shot
                         * builder always used, so kept rows are
                         * indistinguishable from the pre-split output.
                         */
                        const metricRow: JSONObject = this.completeMetricRow({
                          evaluationRow: transformed,
                          datapoint: datapoint as JSONObject,
                          projectId: projectId,
                          primaryEntityId: serviceMetadata.primaryEntityId!,
                          metricPointType: metricPointType,
                          aggregationTemporality: aggregationTemporality,
                          serviceMetadata: serviceMetadata,
                          ...(typeof isMonotonic === "boolean"
                            ? { isMonotonic: isMonotonic }
                            : {}),
                        });

                        /*
                         * A `db.client.*` datapoint that names a server
                         * belongs to that database too. Read off the FINAL
                         * row (after the pipeline rules), and added as a new
                         * array — the row's entityKeys is the resource's
                         * shared array until then.
                         */
                        databaseCallEntityKeys.appendToDatabaseClientMetricRow(
                          metricRow,
                          databaseCaller,
                        );

                        /*
                         * A broker or messaging-client datapoint belongs to
                         * its queue — same rules, keyed off the FINAL name
                         * and attributes (a rule's rename or redaction
                         * decides), resource keys read `resource.`-prefixed
                         * as stored.
                         */
                        messagingEntityKeys.appendToMetricRow(metricRow);

                        /*
                         * A cloud-monitoring datapoint is about one cloud
                         * resource, named on the datapoint - read off the
                         * FINAL row, like the queue key above. Never a RUM
                         * client's (mayNameCloudResources).
                         */
                        if (mayNameCloudResources) {
                          cloudMonitoredResources.observeMetricRow(metricRow);
                        }

                        dbMetrics.push(metricRow);
                        budgetMeter?.recordRow({
                          tableName: AnalyticsTableName.Metric,
                          row: metricRow,
                        });
                        totalMetricsProcessed++;

                        if (
                          dbMetrics.length >= TELEMETRY_METRIC_FLUSH_BATCH_SIZE
                        ) {
                          await this.submitMetricsBuffer(
                            dbMetrics,
                            pendingAcks,
                          );
                        }
                      } catch (datapointError) {
                        if (datapointError instanceof MetricStorageFlushError) {
                          throw datapointError;
                        }
                        logger.warn(
                          `Error processing metric datapoint: ${datapointError instanceof Error ? datapointError.message : String(datapointError)}`,
                        );
                      }
                    }
                  } else {
                    logger.warn(
                      `Unknown metric type or missing dataPoints for metric "${metricName}" (project ${projectId.toString()}, service ${serviceName}). Recognized OTLP types: sum, gauge, histogram, exponentialHistogram, summary.`,
                      {
                        projectId: projectId.toString(),
                        metricName,
                        serviceName,
                      },
                    );
                  }
                } catch (metricError) {
                  if (metricError instanceof MetricStorageFlushError) {
                    throw metricError;
                  }
                  const failedMetricName: string = String(
                    metric?.["name"] || "",
                  );
                  logger.error("Error processing individual metric:", {
                    projectId: projectId.toString(),
                    metricName: failedMetricName,
                    serviceName,
                  });
                  logger.error(metricError, {
                    projectId: projectId.toString(),
                    metricName: failedMetricName,
                  });
                }
              }
            } catch (scopeError) {
              if (scopeError instanceof MetricStorageFlushError) {
                throw scopeError;
              }
              logger.error("Error processing scope metric:", {
                projectId: projectId.toString(),
                serviceName,
              });
              logger.error(scopeError, {
                projectId: projectId.toString(),
              });
            }
          }
        } catch (resourceError) {
          if (resourceError instanceof MetricStorageFlushError) {
            throw resourceError;
          }
          logger.error("Error processing resource metric:", {
            projectId: projectId.toString(),
          });
          logger.error(resourceError, {
            projectId: projectId.toString(),
          });
        }
      }

      // What the agent's data left out was, counted and said (never throws).
      await probeReadAgentData.flush();

      // The batch's attribution, counted in one round trip (#6355, #6386).
      await attribution?.settle();

      await this.submitMetricsBuffer(dbMetrics, pendingAcks, true);

      /*
       * Ack-after-flush: wait for every fan-in batch containing this
       * job's rows to durably land in ClickHouse before the job is
       * allowed to succeed. A rejected ack (batch definitively failed
       * after the writer's own retries) fails the job so BullMQ
       * re-processes the payload.
       */
      await Promise.all(pendingAcks);

      if (totalMetricsProcessed > 0) {
        ActiveTelemetryProjects.markActive(projectId);
      }

      /*
       * Drain the snapshot buffers. Failures are logged and swallowed —
       * snapshots are best-effort and must not affect ClickHouse ingest.
       */
      await this.flushKubernetesSnapshotBuffers({
        projectId,
        resourceBuffer: k8sResourceMetricsBuffer,
        containerBuffer: k8sContainerMetricsBuffer,
        volumeClaimBuffer: k8sVolumeClaimMetricsBuffer,
        nodeFilesystemBuffer: k8sNodeFilesystemBuffer,
      });

      await this.flushDockerSnapshotBuffer({
        projectId,
        buffer: dockerContainerMetricsBuffer,
      });

      await this.flushPodmanSnapshotBuffer({
        projectId,
        buffer: podmanContainerMetricsBuffer,
      });

      await this.flushDockerSwarmTaskMetrics({
        projectId,
        buffer: dockerSwarmTaskMetricsBuffer,
      });

      await this.flushCloudResourceSnapshotBuffer({
        projectId,
        buffer: cloudResourceInstanceMetricsBuffer,
      });

      await this.flushProxmoxSnapshotBuffers({
        projectId,
        resourceBuffer: proxmoxResourceMetricsBuffer,
        clusterBuffer: proxmoxClusterSnapshotBuffer,
        silentNodeReports: proxmoxSilentNodeReports,
      });

      await this.flushOpenStackSnapshotBuffers({
        projectId,
        resourceBuffer: openStackResourceBuffer,
      });

      await this.flushOpenStackOptionalServiceScrapes({
        projectId,
        scrapes: openStackOptionalServiceScrapes,
      });

      await this.flushVMwareSnapshotBuffers({
        projectId,
        resourceBuffer: vmwareResourceMetricsBuffer,
        vcenterBuffer: vmwareVCenterSnapshotBuffer,
        swapRateContexts: vmwareSwapRateContexts,
      });

      await this.flushCephSnapshotBuffers({
        projectId,
        resourceBuffer: cephResourceMetricsBuffer,
        clusterBuffer: cephClusterSnapshotBuffer,
      });

      await this.flushStorageArraySnapshotBuffers({
        projectId,
        resourceBuffer: storageArrayResourceMetricsBuffer,
        arrayBuffer: storageArraySnapshotBuffer,
        declaredSystems: storageArrayDeclaredSystems,
      });

      await this.flushXcpNgSnapshotBuffers({
        projectId,
        resourceBuffer: xcpNgResourceBuffer,
        poolBuffer: xcpNgPoolSnapshotBuffer,
        reportedNames: xcpNgReportedNames,
      });

      await this.flushIoTSnapshotBuffers({
        projectId,
        resourceBuffer: iotResourceMetricsBuffer,
        fleetBuffer: iotFleetSnapshotBuffer,
      });

      await this.flushDatabaseEngineReadings({
        buffer: databaseEngineReadingsBuffer,
      });

      /*
       * Cloud resources the rows named - after the rows are durably written,
       * and best-effort like the snapshot buffers above: discovery must
       * never fail a batch whose telemetry already landed.
       */
      try {
        await this.autoDiscoverCloudMonitoredResources({
          projectId,
          resources: cloudMonitoredResources.getResources(),
        });
      } catch (cloudResourceError) {
        logger.error(
          `Cloud resource discovery failed (best-effort): ${
            cloudResourceError instanceof Error
              ? cloudResourceError.message
              : String(cloudResourceError)
          }`,
        );
      }

      if (totalMetricsProcessed === 0) {
        logger.warn("No valid metrics were processed from the request");
        return;
      }

      try {
        AppMetrics.getIngestRecordsCounter().add(totalMetricsProcessed, {
          "telemetry.signal": "metrics",
        });
        SpanUtil.addAttributesToCurrentSpan({
          "telemetry.records": totalMetricsProcessed,
        });
      } catch {
        // Ignore self-observability errors.
      }

      /*
       * Awaited, not fire-and-forget. Detaching it meant the job completed
       * while its MetricType writes were still outstanding, so the worker
       * immediately pulled the next job and the number of concurrent open
       * catalog writes was bounded by nothing at all — BullMQ concurrency
       * stopped applying to them. Awaiting restores that backpressure, and
       * lets worker.close() drain these before GracefulShutdown tears the
       * Postgres pool down underneath them.
       *
       * Failure stays non-fatal: the catalog is descriptive metadata, and
       * losing it must never fail a batch whose telemetry already landed.
       */
      await TelemetryUtil.indexMetricNameServiceNameMap({
        metricNameServiceNameMap: metricCatalog.metricNameServiceNameMap,
        projectId: projectId,
      }).catch((err: Error) => {
        logger.error("Error indexing metric name service name map");
        logger.error(err);
      });

      logger.debug(
        `Successfully processed ${totalMetricsProcessed} metrics for project: ${(req as TelemetryRequest).projectId}`,
      );

      try {
        dbMetrics.length = 0;

        if (req.body) {
          req.body = null;
        }
      } catch (cleanupError) {
        logger.error("Error during memory cleanup:");
        logger.error(cleanupError);
      }
    } catch (error) {
      /*
       * Settle all outstanding write acks before rethrowing: an error
       * thrown mid-processing (metric parse failure, lost body, ...) must
       * not leave still-pending ack promises to reject unobserved later.
       * The original error stays the one reported to BullMQ.
       */
      await Promise.allSettled(pendingAcks);

      logger.error(
        "Critical error in processMetricsAsync:",
        getLogAttributesFromRequest(req as RequestLike),
      );
      logger.error(error, getLogAttributesFromRequest(req as RequestLike));
      throw error;
    }
  }

  /*
   * Read a string attribute from the merged metric attribute map.
   * Returns "" when the attribute is missing or non-string so callers
   * can rely on a string type.
   */
  private static readSnapshotAttr(
    attrs: Dictionary<AttributeType | Array<AttributeType>>,
    key: string,
  ): string {
    const v: AttributeType | Array<AttributeType> | undefined = attrs[key];
    if (typeof v === "string") {
      return v;
    }
    return "";
  }

  /*
   * An OTLP scope's name, or undefined when the scope (or its name) is
   * missing or not a string.
   */
  private static readScopeName(scope: unknown): string | undefined {
    if (!scope || typeof scope !== "object" || Array.isArray(scope)) {
      return undefined;
    }
    const name: unknown = (scope as JSONObject)["name"];
    return typeof name === "string" ? name : undefined;
  }

  /*
   * Container CPU → percent of one core, for the container rows.
   *
   * The docker_stats receiver's container.cpu.utilization is a percent of
   * one core (100% is one full core) declared "1", and its unit has
   * already been read as "%" by the time it gets here (the metric loop,
   * ContainerStatsPercentUnit): it is taken as it is. Multiplying it by 100,
   * as this did for every "1", put a container using 7% of a core in its
   * row as 700%. A "1" that is still "1" here came from another producer of
   * the name, and means a 0-1 fraction of a core: times 100. Kubernetes CPU
   * uses `cpuCoresToPercent` below, which divides cores by node allocatable.
   */
  private static cpuValueToPercent(
    rawValue: number,
    metricUnit: string | undefined,
  ): number {
    const unit: string = (metricUnit || "").trim();
    if (unit === "%") {
      return rawValue;
    }
    return rawValue * 100;
  }

  /*
   * Per-(cluster, node) allocatable CPU cores, learned from the
   * `k8s.node.allocatable_cpu` metric (k8s_cluster receiver). This is
   * the denominator that turns cores-valued `*.cpu.utilization` metrics
   * into a true percentage. In-memory and best-effort: it warms within
   * one collection interval and is shared across this worker's batches.
   */
  private static readonly NODE_ALLOCATABLE_TTL_MS: number = 30 * 60 * 1000;
  private static nodeAllocatableCpuByCluster: Map<
    string,
    Map<string, { cores: number; at: number }>
  > = new Map();

  private static updateNodeAllocatableCpu(
    clusterIdStr: string,
    nodeName: string,
    cores: number,
    atMs: number,
  ): void {
    if (!nodeName || !Number.isFinite(cores) || cores <= 0) {
      return;
    }
    let byNode: Map<string, { cores: number; at: number }> | undefined =
      this.nodeAllocatableCpuByCluster.get(clusterIdStr);
    if (!byNode) {
      byNode = new Map();
      this.nodeAllocatableCpuByCluster.set(clusterIdStr, byNode);
    }
    byNode.set(nodeName, { cores: cores, at: atMs });
  }

  /*
   * Resolve the allocatable CPU cores to divide by. Prefers the exact
   * node; falls back to the cluster's average node size when the node
   * hasn't been seen yet (e.g. a pod metric arriving before its node's
   * allocatable). Returns 0 when nothing is known, signalling the caller
   * to leave the stored CPU% untouched.
   */
  private static lookupNodeAllocatableCpu(
    clusterIdStr: string,
    nodeName: string,
    nowMs: number,
  ): number {
    const byNode: Map<string, { cores: number; at: number }> | undefined =
      this.nodeAllocatableCpuByCluster.get(clusterIdStr);
    if (!byNode || byNode.size === 0) {
      return 0;
    }
    const exact: { cores: number; at: number } | undefined = nodeName
      ? byNode.get(nodeName)
      : undefined;
    if (exact && nowMs - exact.at <= this.NODE_ALLOCATABLE_TTL_MS) {
      return exact.cores;
    }
    let sum: number = 0;
    let count: number = 0;
    for (const entry of byNode.values()) {
      if (nowMs - entry.at <= this.NODE_ALLOCATABLE_TTL_MS) {
        sum += entry.cores;
        count++;
      }
    }
    return count > 0 ? sum / count : 0;
  }

  /*
   * Convert a raw Kubernetes CPU datapoint to "% of the node's
   * allocatable CPU". The kubeletstats `*.cpu.utilization` metrics are
   * CPU *cores in use* (not a 0-1 ratio), so we divide by the node's
   * allocatable cores rather than multiplying by 100 — the old
   * behaviour produced numbers like 711% for a busy multi-core node. A
   * "%"-unit datapoint is taken as-is. Returns null when allocatable is
   * unknown so the snapshot keeps its previous CPU value instead of
   * writing a wrong one.
   */
  private static cpuCoresToPercent(
    rawValue: number,
    metricUnit: string | undefined,
    clusterIdStr: string,
    nodeName: string,
    nowMs: number,
  ): number | null {
    const unit: string = (metricUnit || "").trim();
    if (unit === "%") {
      return rawValue;
    }
    const allocatableCores: number = this.lookupNodeAllocatableCpu(
      clusterIdStr,
      nodeName,
      nowMs,
    );
    if (allocatableCores <= 0) {
      return null;
    }
    return (rawValue / allocatableCores) * 100;
  }

  /*
   * Per-(cluster, node) allocatable memory (bytes), learned from the
   * `k8s.node.allocatable_memory` metric (k8s_cluster receiver). The
   * memory analogue of the allocatable-CPU cache above: the denominator
   * that turns bytes-valued `*.memory.usage` metrics into a true
   * percentage. In-memory, best-effort, shared across this worker's
   * batches.
   */
  private static nodeAllocatableMemoryByCluster: Map<
    string,
    Map<string, { bytes: number; at: number }>
  > = new Map();

  private static updateNodeAllocatableMemory(
    clusterIdStr: string,
    nodeName: string,
    bytes: number,
    atMs: number,
  ): void {
    if (!nodeName || !Number.isFinite(bytes) || bytes <= 0) {
      return;
    }
    let byNode: Map<string, { bytes: number; at: number }> | undefined =
      this.nodeAllocatableMemoryByCluster.get(clusterIdStr);
    if (!byNode) {
      byNode = new Map();
      this.nodeAllocatableMemoryByCluster.set(clusterIdStr, byNode);
    }
    byNode.set(nodeName, { bytes: bytes, at: atMs });
  }

  /*
   * Resolve the allocatable memory bytes to divide by. Prefers the
   * exact node; falls back to the cluster's average node size when the
   * node hasn't been seen yet. Returns 0 when nothing is known,
   * signalling the caller to leave the stored memory% untouched.
   */
  private static lookupNodeAllocatableMemory(
    clusterIdStr: string,
    nodeName: string,
    nowMs: number,
  ): number {
    const byNode: Map<string, { bytes: number; at: number }> | undefined =
      this.nodeAllocatableMemoryByCluster.get(clusterIdStr);
    if (!byNode || byNode.size === 0) {
      return 0;
    }
    const exact: { bytes: number; at: number } | undefined = nodeName
      ? byNode.get(nodeName)
      : undefined;
    if (exact && nowMs - exact.at <= this.NODE_ALLOCATABLE_TTL_MS) {
      return exact.bytes;
    }
    let sum: number = 0;
    let count: number = 0;
    for (const entry of byNode.values()) {
      if (nowMs - entry.at <= this.NODE_ALLOCATABLE_TTL_MS) {
        sum += entry.bytes;
        count++;
      }
    }
    return count > 0 ? sum / count : 0;
  }

  /*
   * Convert a raw Kubernetes memory-usage datapoint (bytes) to "% of the
   * node's allocatable memory". Mirrors `cpuCoresToPercent`. Returns
   * null when allocatable memory is unknown so the snapshot keeps its
   * previous memory% instead of writing a wrong one.
   */
  private static memoryBytesToPercent(
    rawValue: number,
    clusterIdStr: string,
    nodeName: string,
    nowMs: number,
  ): number | null {
    const allocatableBytes: number = this.lookupNodeAllocatableMemory(
      clusterIdStr,
      nodeName,
      nowMs,
    );
    if (allocatableBytes <= 0) {
      return null;
    }
    return (rawValue / allocatableBytes) * 100;
  }

  /*
   * Match an allow-listed Kubernetes metric to its target snapshot
   * row, fold the latest CPU/memory point into the per-cluster
   * buffer. Cheap: every check is a string compare against attrs.
   */
  private static bufferKubernetesSnapshotMetric(data: {
    clusterIdStr: string;
    metricName: string;
    metricUnit: string | undefined;
    datapoint: JSONObject;
    metricAttributes: Dictionary<AttributeType | Array<AttributeType>>;
    resourceBuffer: Map<string, Map<string, ResourceMetricBufferEntry>>;
    containerBuffer: Map<string, Map<string, ContainerMetricBufferEntry>>;
    volumeClaimBuffer?:
      | Map<string, Map<string, VolumeClaimMetricBufferEntry>>
      | undefined;
    nodeFilesystemBuffer?:
      | Map<string, Map<string, NodeFilesystemBufferEntry>>
      | undefined;
  }): void {
    const valueFromInt: number | null = this.toNumberOrNull(
      data.datapoint["asInt"],
    );
    const valueFromDouble: number | null = this.toNumberOrNull(
      data.datapoint["asDouble"],
    );
    const rawValue: number | null = valueFromDouble ?? valueFromInt;
    if (rawValue === null) {
      return;
    }

    const ts: MetricTimestamp = this.safeParseUnixNano(
      data.datapoint["timeUnixNano"] as string | number | undefined,
      "k8s snapshot timeUnixNano",
    );

    const attrs: Dictionary<AttributeType | Array<AttributeType>> =
      data.metricAttributes;
    const ns: string = this.readSnapshotAttr(
      attrs,
      "resource.k8s.namespace.name",
    );

    const nowMs: number = Date.now();

    /*
     * `k8s.node.allocatable_cpu` isn't a displayed snapshot metric — it
     * is the CPU% denominator. Cache its latest value per node and stop;
     * never fold it as a Node row.
     */
    if (data.metricName === K8S_NODE_ALLOCATABLE_CPU_METRIC) {
      this.updateNodeAllocatableCpu(
        data.clusterIdStr,
        this.readSnapshotAttr(attrs, "resource.k8s.node.name"),
        rawValue,
        nowMs,
      );
      return;
    }

    /*
     * `k8s.node.allocatable_memory` is the memory% denominator, not a
     * displayed Node row. Cache its latest value per node and stop.
     */
    if (data.metricName === K8S_NODE_ALLOCATABLE_MEMORY_METRIC) {
      this.updateNodeAllocatableMemory(
        data.clusterIdStr,
        this.readSnapshotAttr(attrs, "resource.k8s.node.name"),
        rawValue,
        nowMs,
      );
      return;
    }

    /*
     * A node's disks belong to the node's row, its image filesystem's
     * reading too, which arrives as each of its containers' root
     * filesystem: never a container's or a pod's row, and never the node's
     * CPU and memory reading.
     */
    if (K8S_NODE_FILESYSTEM_METRIC_NAMES.has(data.metricName)) {
      const nodeName: string = this.readSnapshotAttr(
        attrs,
        "resource.k8s.node.name",
      );
      if (nodeName && data.nodeFilesystemBuffer) {
        this.foldNodeFilesystemSnapshot({
          buffer: data.nodeFilesystemBuffer,
          clusterIdStr: data.clusterIdStr,
          nodeName,
          metricName: data.metricName,
          value: rawValue,
          observedAt: ts.date,
        });
      }
      return;
    }

    /*
     * A volume's usage belongs to the claim its pod mounts it from, when it
     * is mounted from one: a claim's row, never the pod's or the node's.
     */
    if (data.metricName.startsWith("k8s.volume.")) {
      const claimName: string = this.readSnapshotAttr(
        attrs,
        "resource.k8s.persistentvolumeclaim.name",
      );
      if (!claimName || !ns || !data.volumeClaimBuffer) {
        return;
      }
      this.foldVolumeClaimSnapshot({
        buffer: data.volumeClaimBuffer,
        clusterIdStr: data.clusterIdStr,
        ns,
        claimName,
        metricName: data.metricName,
        value: rawValue,
        observedAt: ts.date,
      });
      return;
    }

    /*
     * The node a pod/container/node metric belongs to — the key for its
     * allocatable CPU denominator.
     */
    const nodeName: string = this.readSnapshotAttr(
      attrs,
      "resource.k8s.node.name",
    );

    const isCpu: boolean = data.metricName.endsWith(".cpu.utilization");
    const isMem: boolean = data.metricName.endsWith(".memory.usage");

    if (data.metricName.startsWith("container.")) {
      const podName: string = this.readSnapshotAttr(
        attrs,
        "resource.k8s.pod.name",
      );
      const containerName: string = this.readSnapshotAttr(
        attrs,
        "resource.k8s.container.name",
      );
      if (!podName || !containerName) {
        return;
      }
      this.foldContainerSnapshot({
        buffer: data.containerBuffer,
        clusterIdStr: data.clusterIdStr,
        ns,
        podName,
        containerName,
        cpuPercent: isCpu
          ? this.cpuCoresToPercent(
              rawValue,
              data.metricUnit,
              data.clusterIdStr,
              nodeName,
              nowMs,
            )
          : null,
        memoryBytes: isMem ? Math.max(0, Math.trunc(rawValue)) : null,
        observedAt: ts.date,
      });
      return;
    }

    if (data.metricName.startsWith("k8s.pod.")) {
      const podName: string = this.readSnapshotAttr(
        attrs,
        "resource.k8s.pod.name",
      );
      if (!podName) {
        return;
      }
      /*
       * Pull the resolved Deployment / CronJob names off the metric
       * attributes (the OTel collector walks the owner chain). These
       * are denormalized onto the Pod row so the Deployments and
       * CronJobs list views can SUM over them without inventorying
       * ReplicaSets or doing a 2-hop SQL join.
       */
      const deployName: string = this.readSnapshotAttr(
        attrs,
        "resource.k8s.deployment.name",
      );
      const cronName: string = this.readSnapshotAttr(
        attrs,
        "resource.k8s.cronjob.name",
      );
      this.foldResourceSnapshot({
        buffer: data.resourceBuffer,
        clusterIdStr: data.clusterIdStr,
        kind: "Pod",
        ns,
        name: podName,
        cpuPercent: isCpu
          ? this.cpuCoresToPercent(
              rawValue,
              data.metricUnit,
              data.clusterIdStr,
              nodeName,
              nowMs,
            )
          : null,
        memoryBytes: isMem ? Math.max(0, Math.trunc(rawValue)) : null,
        memoryPercent:
          isMem && rawValue >= 0
            ? this.memoryBytesToPercent(
                rawValue,
                data.clusterIdStr,
                nodeName,
                nowMs,
              )
            : null,
        observedAt: ts.date,
        controllerDeploymentName: deployName || null,
        controllerCronJobName: cronName || null,
      });
      return;
    }

    if (data.metricName.startsWith("k8s.node.")) {
      if (!nodeName) {
        return;
      }
      this.foldResourceSnapshot({
        buffer: data.resourceBuffer,
        clusterIdStr: data.clusterIdStr,
        kind: "Node",
        ns: "", // Nodes are cluster-scoped
        name: nodeName,
        cpuPercent: isCpu
          ? this.cpuCoresToPercent(
              rawValue,
              data.metricUnit,
              data.clusterIdStr,
              nodeName,
              nowMs,
            )
          : null,
        memoryBytes: isMem ? Math.max(0, Math.trunc(rawValue)) : null,
        memoryPercent:
          isMem && rawValue >= 0
            ? this.memoryBytesToPercent(
                rawValue,
                data.clusterIdStr,
                nodeName,
                nowMs,
              )
            : null,
        observedAt: ts.date,
        controllerDeploymentName: null,
        controllerCronJobName: null,
      });
      return;
    }
  }

  private static foldResourceSnapshot(data: {
    buffer: Map<string, Map<string, ResourceMetricBufferEntry>>;
    clusterIdStr: string;
    kind: string;
    ns: string;
    name: string;
    cpuPercent: number | null;
    memoryBytes: number | null;
    memoryPercent: number | null;
    observedAt: Date;
    controllerDeploymentName: string | null;
    controllerCronJobName: string | null;
  }): void {
    let perCluster: Map<string, ResourceMetricBufferEntry> | undefined =
      data.buffer.get(data.clusterIdStr);
    if (!perCluster) {
      perCluster = new Map();
      data.buffer.set(data.clusterIdStr, perCluster);
    }
    const key: string = `${data.kind}|${data.ns}|${data.name}`;
    const existing: ResourceMetricBufferEntry | undefined = perCluster.get(key);
    if (!existing) {
      perCluster.set(key, {
        kind: data.kind,
        namespaceKey: data.ns,
        name: data.name,
        cpuPercent: data.cpuPercent,
        memoryBytes: data.memoryBytes,
        memoryPercent: data.memoryPercent,
        observedAt: data.observedAt,
        controllerDeploymentName: data.controllerDeploymentName,
        controllerCronJobName: data.controllerCronJobName,
      });
      return;
    }
    if (data.cpuPercent !== null && data.observedAt >= existing.observedAt) {
      existing.cpuPercent = data.cpuPercent;
    }
    if (data.memoryBytes !== null && data.observedAt >= existing.observedAt) {
      existing.memoryBytes = data.memoryBytes;
    }
    if (data.memoryPercent !== null && data.observedAt >= existing.observedAt) {
      existing.memoryPercent = data.memoryPercent;
    }
    if (data.observedAt > existing.observedAt) {
      existing.observedAt = data.observedAt;
    }
    /*
     * Controller names don't change for a Pod; first-non-null wins so
     * later batches missing the attribute don't blank the row.
     */
    if (
      data.controllerDeploymentName !== null &&
      existing.controllerDeploymentName === null
    ) {
      existing.controllerDeploymentName = data.controllerDeploymentName;
    }
    if (
      data.controllerCronJobName !== null &&
      existing.controllerCronJobName === null
    ) {
      existing.controllerCronJobName = data.controllerCronJobName;
    }
  }

  private static foldContainerSnapshot(data: {
    buffer: Map<string, Map<string, ContainerMetricBufferEntry>>;
    clusterIdStr: string;
    ns: string;
    podName: string;
    containerName: string;
    cpuPercent: number | null;
    memoryBytes: number | null;
    observedAt: Date;
  }): void {
    let perCluster: Map<string, ContainerMetricBufferEntry> | undefined =
      data.buffer.get(data.clusterIdStr);
    if (!perCluster) {
      perCluster = new Map();
      data.buffer.set(data.clusterIdStr, perCluster);
    }
    const key: string = `${data.ns}|${data.podName}|${data.containerName}`;
    const existing: ContainerMetricBufferEntry | undefined =
      perCluster.get(key);
    if (!existing) {
      perCluster.set(key, {
        podNamespaceKey: data.ns,
        podName: data.podName,
        name: data.containerName,
        cpuPercent: data.cpuPercent,
        memoryBytes: data.memoryBytes,
        observedAt: data.observedAt,
      });
      return;
    }
    if (data.cpuPercent !== null && data.observedAt >= existing.observedAt) {
      existing.cpuPercent = data.cpuPercent;
    }
    if (data.memoryBytes !== null && data.observedAt >= existing.observedAt) {
      existing.memoryBytes = data.memoryBytes;
    }
    if (data.observedAt > existing.observedAt) {
      existing.observedAt = data.observedAt;
    }
  }

  /*
   * Fold one volume reading of a persistent volume claim into the batch's
   * buffer. Every pod that mounts the claim reports the same filesystem, so
   * the claim keeps each reading's latest point, whichever pod sent it.
   */
  private static foldVolumeClaimSnapshot(data: {
    buffer: Map<string, Map<string, VolumeClaimMetricBufferEntry>>;
    clusterIdStr: string;
    ns: string;
    claimName: string;
    metricName: string;
    value: number;
    observedAt: Date;
  }): void {
    if (!Number.isFinite(data.value) || data.value < 0) {
      return;
    }

    let perCluster: Map<string, VolumeClaimMetricBufferEntry> | undefined =
      data.buffer.get(data.clusterIdStr);
    if (!perCluster) {
      perCluster = new Map();
      data.buffer.set(data.clusterIdStr, perCluster);
    }

    const key: string = `${data.ns}|${data.claimName}`;
    let entry: VolumeClaimMetricBufferEntry | undefined = perCluster.get(key);
    if (!entry) {
      entry = {
        namespaceKey: data.ns,
        claimName: data.claimName,
        capacityBytes: null,
        availableBytes: null,
        inodes: null,
        inodesFree: null,
        capacityAt: null,
        availableAt: null,
        inodesAt: null,
        inodesFreeAt: null,
        observedAt: data.observedAt,
      };
      perCluster.set(key, entry);
    }

    const value: number = Math.trunc(data.value);
    const isNewer: (at: Date | null) => boolean = (
      at: Date | null,
    ): boolean => {
      return at === null || data.observedAt >= at;
    };

    if (data.metricName === K8S_VOLUME_CAPACITY_METRIC) {
      if (isNewer(entry.capacityAt)) {
        entry.capacityBytes = value;
        entry.capacityAt = data.observedAt;
      }
    } else if (data.metricName === K8S_VOLUME_AVAILABLE_METRIC) {
      if (isNewer(entry.availableAt)) {
        entry.availableBytes = value;
        entry.availableAt = data.observedAt;
      }
    } else if (data.metricName === K8S_VOLUME_INODES_METRIC) {
      if (isNewer(entry.inodesAt)) {
        entry.inodes = value;
        entry.inodesAt = data.observedAt;
      }
    } else if (data.metricName === K8S_VOLUME_INODES_FREE_METRIC) {
      if (isNewer(entry.inodesFreeAt)) {
        entry.inodesFree = value;
        entry.inodesFreeAt = data.observedAt;
      }
    } else {
      return;
    }

    if (data.observedAt > entry.observedAt) {
      entry.observedAt = data.observedAt;
    }
  }

  /*
   * Fold one reading of a node's disks into the batch's buffer, the latest
   * point of each winning: its root filesystem's, or its image filesystem's
   * - the same for every container of the node, whichever sent it.
   */
  private static foldNodeFilesystemSnapshot(data: {
    buffer: Map<string, Map<string, NodeFilesystemBufferEntry>>;
    clusterIdStr: string;
    nodeName: string;
    metricName: string;
    value: number;
    observedAt: Date;
  }): void {
    if (!Number.isFinite(data.value) || data.value < 0) {
      return;
    }

    let perCluster: Map<string, NodeFilesystemBufferEntry> | undefined =
      data.buffer.get(data.clusterIdStr);
    if (!perCluster) {
      perCluster = new Map();
      data.buffer.set(data.clusterIdStr, perCluster);
    }

    let entry: NodeFilesystemBufferEntry | undefined = perCluster.get(
      data.nodeName,
    );
    if (!entry) {
      entry = {
        nodeName: data.nodeName,
        rootCapacity: null,
        rootAvailable: null,
        imageCapacity: null,
        imageAvailable: null,
        observedAt: data.observedAt,
      };
      perCluster.set(data.nodeName, entry);
    }

    const reading: NodeFilesystemReading = {
      value: Math.trunc(data.value),
      at: data.observedAt,
    };
    const newer: (current: NodeFilesystemReading | null) => boolean = (
      current: NodeFilesystemReading | null,
    ): boolean => {
      return current === null || data.observedAt >= current.at;
    };

    switch (data.metricName) {
      case K8S_NODE_FS_CAPACITY_METRIC:
        if (newer(entry.rootCapacity)) {
          entry.rootCapacity = reading;
        }
        break;
      case K8S_NODE_FS_AVAILABLE_METRIC:
        if (newer(entry.rootAvailable)) {
          entry.rootAvailable = reading;
        }
        break;
      case K8S_CONTAINER_FS_CAPACITY_METRIC:
        if (newer(entry.imageCapacity)) {
          entry.imageCapacity = reading;
        }
        break;
      case K8S_CONTAINER_FS_AVAILABLE_METRIC:
        if (newer(entry.imageAvailable)) {
          entry.imageAvailable = reading;
        }
        break;
      default:
        return;
    }

    if (data.observedAt > entry.observedAt) {
      entry.observedAt = data.observedAt;
    }
  }

  /*
   * A node's disks as the row takes them. Whether its image filesystem is
   * a disk of its own is told only from one scrape's readings of both (the
   * kubelet reads them at the same moment, so the same filesystem reads
   * the same); a batch that cannot tell leaves what is stored.
   */
  public static toNodeFilesystem(
    entry: NodeFilesystemBufferEntry,
  ): ResourceLatestNodeFilesystem {
    let imageFs: KubernetesImageFsReading = { state: "unknown" };

    if (
      entry.rootCapacity &&
      entry.rootAvailable &&
      entry.imageCapacity &&
      entry.imageAvailable &&
      entry.rootCapacity.at.getTime() === entry.imageCapacity.at.getTime() &&
      entry.rootAvailable.at.getTime() === entry.imageAvailable.at.getTime()
    ) {
      const isSeparate: boolean | null = isSeparateKubernetesImageFs({
        rootCapacityBytes: entry.rootCapacity.value,
        rootAvailableBytes: entry.rootAvailable.value,
        imageCapacityBytes: entry.imageCapacity.value,
        imageAvailableBytes: entry.imageAvailable.value,
      });
      if (isSeparate === true) {
        imageFs = {
          state: "separate",
          capacityBytes: entry.imageCapacity.value,
          availableBytes: entry.imageAvailable.value,
        };
      } else if (isSeparate === false) {
        imageFs = { state: "same" };
      }
    }

    return {
      name: entry.nodeName,
      capacityBytes: entry.rootCapacity ? entry.rootCapacity.value : null,
      availableBytes: entry.rootAvailable ? entry.rootAvailable.value : null,
      imageFs: imageFs,
      observedAt: entry.observedAt,
    };
  }

  private static async flushKubernetesSnapshotBuffers(data: {
    projectId: ObjectID;
    resourceBuffer: Map<string, Map<string, ResourceMetricBufferEntry>>;
    containerBuffer: Map<string, Map<string, ContainerMetricBufferEntry>>;
    volumeClaimBuffer?:
      | Map<string, Map<string, VolumeClaimMetricBufferEntry>>
      | undefined;
    nodeFilesystemBuffer?:
      | Map<string, Map<string, NodeFilesystemBufferEntry>>
      | undefined;
  }): Promise<void> {
    if (data.resourceBuffer.size > 0) {
      for (const [clusterIdStr, byKey] of data.resourceBuffer.entries()) {
        if (byKey.size === 0) {
          continue;
        }
        const selection: SnapshotThrottleSelection<ResourceMetricBufferEntry> =
          await IngestSnapshotThrottle.filterDueItems({
            namespace: "k8s-resource",
            items: Array.from(byKey.values()),
            getEntityKey: (e: ResourceMetricBufferEntry): string => {
              return `${clusterIdStr}:${e.kind}:${e.namespaceKey}:${e.name}`;
            },
            getFingerprint: (e: ResourceMetricBufferEntry): string => {
              return IngestSnapshotThrottle.computeFingerprint([
                e.controllerDeploymentName,
                e.controllerCronJobName,
              ]);
            },
          });
        if (selection.dueItems.length === 0) {
          continue;
        }
        try {
          const metrics: Array<ResourceLatestMetric> = selection.dueItems.map(
            (e: ResourceMetricBufferEntry): ResourceLatestMetric => {
              return {
                kind: e.kind,
                namespaceKey: e.namespaceKey,
                name: e.name,
                cpuPercent: e.cpuPercent,
                memoryBytes: e.memoryBytes,
                memoryPercent: e.memoryPercent,
                observedAt: e.observedAt,
                controllerDeploymentName: e.controllerDeploymentName,
                controllerCronJobName: e.controllerCronJobName,
              };
            },
          );
          await KubernetesResourceService.bulkUpdateLatestMetrics({
            projectId: data.projectId,
            kubernetesClusterId: new ObjectID(clusterIdStr),
            metrics,
          });
          selection.commit();
        } catch (err) {
          await selection.release();
          logger.warn(
            `K8s snapshot writeback (resource) failed for cluster ${clusterIdStr}: ${err instanceof Error ? err.message : String(err)}`,
          );
        }
      }
    }

    if (data.containerBuffer.size > 0) {
      for (const [clusterIdStr, byKey] of data.containerBuffer.entries()) {
        if (byKey.size === 0) {
          continue;
        }
        const selection: SnapshotThrottleSelection<ContainerMetricBufferEntry> =
          await IngestSnapshotThrottle.filterDueItems({
            namespace: "k8s-container",
            items: Array.from(byKey.values()),
            getEntityKey: (e: ContainerMetricBufferEntry): string => {
              return `${clusterIdStr}:${e.podNamespaceKey}:${e.podName}:${e.name}`;
            },
            getFingerprint: (): string => {
              return "1";
            },
          });
        if (selection.dueItems.length === 0) {
          continue;
        }
        try {
          const metrics: Array<ContainerLatestMetric> = selection.dueItems.map(
            (e: ContainerMetricBufferEntry): ContainerLatestMetric => {
              return {
                podNamespaceKey: e.podNamespaceKey,
                podName: e.podName,
                name: e.name,
                cpuPercent: e.cpuPercent,
                memoryBytes: e.memoryBytes,
                observedAt: e.observedAt,
              };
            },
          );
          await KubernetesContainerService.bulkUpdateLatestMetrics({
            projectId: data.projectId,
            kubernetesClusterId: new ObjectID(clusterIdStr),
            metrics,
          });
          selection.commit();
        } catch (err) {
          await selection.release();
          logger.warn(
            `K8s snapshot writeback (container) failed for cluster ${clusterIdStr}: ${err instanceof Error ? err.message : String(err)}`,
          );
        }
      }
    }

    if (data.volumeClaimBuffer && data.volumeClaimBuffer.size > 0) {
      for (const [clusterIdStr, byKey] of data.volumeClaimBuffer.entries()) {
        if (byKey.size === 0) {
          continue;
        }
        const selection: SnapshotThrottleSelection<VolumeClaimMetricBufferEntry> =
          await IngestSnapshotThrottle.filterDueItems({
            namespace: "k8s-volume-claim",
            items: Array.from(byKey.values()),
            getEntityKey: (e: VolumeClaimMetricBufferEntry): string => {
              return `${clusterIdStr}:${e.namespaceKey}:${e.claimName}`;
            },
            getFingerprint: (): string => {
              return "1";
            },
          });
        if (selection.dueItems.length === 0) {
          continue;
        }
        try {
          const volumes: Array<ResourceLatestVolumeStats> =
            selection.dueItems.map(
              (e: VolumeClaimMetricBufferEntry): ResourceLatestVolumeStats => {
                return {
                  namespaceKey: e.namespaceKey,
                  name: e.claimName,
                  capacityBytes: e.capacityBytes,
                  availableBytes: e.availableBytes,
                  inodes: e.inodes,
                  inodesFree: e.inodesFree,
                  observedAt: e.observedAt,
                };
              },
            );
          await KubernetesResourceService.bulkUpdateLatestVolumeStats({
            projectId: data.projectId,
            kubernetesClusterId: new ObjectID(clusterIdStr),
            volumes,
          });
          selection.commit();
        } catch (err) {
          await selection.release();
          logger.warn(
            `K8s snapshot writeback (volume claim) failed for cluster ${clusterIdStr}: ${err instanceof Error ? err.message : String(err)}`,
          );
        }
      }
    }

    if (data.nodeFilesystemBuffer && data.nodeFilesystemBuffer.size > 0) {
      for (const [
        clusterIdStr,
        byNode,
      ] of data.nodeFilesystemBuffer.entries()) {
        if (byNode.size === 0) {
          continue;
        }
        const allNodes: Array<ResourceLatestNodeFilesystem> = Array.from(
          byNode.values(),
        ).map((entry: NodeFilesystemBufferEntry) => {
          return this.toNodeFilesystem(entry);
        });
        const selection: SnapshotThrottleSelection<ResourceLatestNodeFilesystem> =
          await IngestSnapshotThrottle.filterDueItems({
            namespace: "k8s-node-fs",
            items: allNodes,
            getEntityKey: (node: ResourceLatestNodeFilesystem): string => {
              return `${clusterIdStr}:${node.name}`;
            },
            getFingerprint: (node: ResourceLatestNodeFilesystem): string => {
              return IngestSnapshotThrottle.computeFingerprint([
                node.imageFs.state,
              ]);
            },
          });
        if (selection.dueItems.length === 0) {
          continue;
        }
        try {
          await KubernetesResourceService.bulkUpdateLatestNodeFilesystems({
            projectId: data.projectId,
            kubernetesClusterId: new ObjectID(clusterIdStr),
            nodes: selection.dueItems,
          });
          selection.commit();
        } catch (err) {
          await selection.release();
          logger.warn(
            `K8s snapshot writeback (node filesystem) failed for cluster ${clusterIdStr}: ${err instanceof Error ? err.message : String(err)}`,
          );
        }
      }
    }
  }

  /*
   * Match a Docker container metric to its row, fold the latest CPU
   * or memory point into the per-host buffer. Identical pattern to
   * the K8s buffering, but Docker has no separate inventory snapshot
   * stream — every metric flush both creates and updates rows in
   * one ON-CONFLICT statement.
   */
  /*
   * Mirror the latest CPU/memory of a Docker Swarm task's container onto
   * its DockerSwarmResource Task row. Swarm task containers are named
   * `<service>.<slot|nodeId>.<taskId>` by Docker, so the task id (the Task
   * externalId `task/<taskId>`) is the last dot-segment of
   * resource.container.name. A metric whose task is not yet inventoried is a
   * harmless no-op (bulkUpdateLatestMetrics only UPDATEs existing rows; the
   * next inventory snapshot reconciles).
   */
  private static bufferDockerSwarmTaskMetric(data: {
    clusterIdStr: string;
    metricName: string;
    metricUnit: string | undefined;
    datapoint: JSONObject;
    metricAttributes: Dictionary<AttributeType | Array<AttributeType>>;
    buffer: Map<string, Map<string, DockerSwarmTaskMetricBufferEntry>>;
  }): void {
    const valueFromInt: number | null = this.toNumberOrNull(
      data.datapoint["asInt"],
    );
    const valueFromDouble: number | null = this.toNumberOrNull(
      data.datapoint["asDouble"],
    );
    const rawValue: number | null = valueFromDouble ?? valueFromInt;
    if (rawValue === null) {
      return;
    }

    const ts: MetricTimestamp = this.safeParseUnixNano(
      data.datapoint["timeUnixNano"] as string | number | undefined,
      "docker swarm task timeUnixNano",
    );

    const attrs: Dictionary<AttributeType | Array<AttributeType>> =
      data.metricAttributes;
    const containerName: string = this.readSnapshotAttr(
      attrs,
      "resource.container.name",
    );
    if (!containerName) {
      return;
    }

    /*
     * `<service>.<slot|nodeId>.<taskId>` — need at least 3 segments to be a
     * swarm task container; the last segment is the task id.
     */
    const segments: Array<string> = containerName.split(".");
    if (segments.length < 3) {
      return;
    }
    const taskId: string = segments[segments.length - 1] || "";
    if (!taskId) {
      return;
    }
    const taskExternalId: string = `task/${taskId}`;

    const isCpu: boolean = data.metricName === "container.cpu.utilization";
    const isMemBytes: boolean =
      data.metricName === "container.memory.usage.total";
    const isMemPct: boolean = data.metricName === "container.memory.percent";

    this.foldDockerSwarmTaskSnapshot({
      buffer: data.buffer,
      clusterIdStr: data.clusterIdStr,
      taskExternalId,
      cpuPercent: isCpu
        ? this.cpuValueToPercent(rawValue, data.metricUnit)
        : null,
      memoryBytes: isMemBytes ? Math.max(0, Math.trunc(rawValue)) : null,
      memoryPercent: isMemPct ? rawValue : null,
      observedAt: ts.date,
    });
  }

  private static foldDockerSwarmTaskSnapshot(data: {
    buffer: Map<string, Map<string, DockerSwarmTaskMetricBufferEntry>>;
    clusterIdStr: string;
    taskExternalId: string;
    cpuPercent: number | null;
    memoryBytes: number | null;
    memoryPercent: number | null;
    observedAt: Date;
  }): void {
    let perCluster: Map<string, DockerSwarmTaskMetricBufferEntry> | undefined =
      data.buffer.get(data.clusterIdStr);
    if (!perCluster) {
      perCluster = new Map();
      data.buffer.set(data.clusterIdStr, perCluster);
    }
    const existing: DockerSwarmTaskMetricBufferEntry | undefined =
      perCluster.get(data.taskExternalId);
    if (!existing) {
      perCluster.set(data.taskExternalId, {
        taskExternalId: data.taskExternalId,
        cpuPercent: data.cpuPercent,
        memoryBytes: data.memoryBytes,
        memoryPercent: data.memoryPercent,
        observedAt: data.observedAt,
      });
      return;
    }
    const newer: boolean = data.observedAt >= existing.observedAt;
    if (data.cpuPercent !== null && newer) {
      existing.cpuPercent = data.cpuPercent;
    }
    if (data.memoryBytes !== null && newer) {
      existing.memoryBytes = data.memoryBytes;
    }
    if (data.memoryPercent !== null && newer) {
      existing.memoryPercent = data.memoryPercent;
    }
    if (data.observedAt > existing.observedAt) {
      existing.observedAt = data.observedAt;
    }
  }

  private static async flushDockerSwarmTaskMetrics(data: {
    projectId: ObjectID;
    buffer: Map<string, Map<string, DockerSwarmTaskMetricBufferEntry>>;
  }): Promise<void> {
    if (data.buffer.size === 0) {
      return;
    }
    for (const [clusterIdStr, byKey] of data.buffer.entries()) {
      if (byKey.size === 0) {
        continue;
      }
      const selection: SnapshotThrottleSelection<DockerSwarmTaskMetricBufferEntry> =
        await IngestSnapshotThrottle.filterDueItems({
          namespace: "docker-swarm-task",
          items: Array.from(byKey.values()),
          getEntityKey: (e: DockerSwarmTaskMetricBufferEntry): string => {
            return `${clusterIdStr}:${e.taskExternalId}`;
          },
          getFingerprint: (): string => {
            return "1";
          },
        });
      if (selection.dueItems.length === 0) {
        continue;
      }
      try {
        const metrics: Array<DockerSwarmResourceLatestMetric> =
          selection.dueItems.map(
            (
              e: DockerSwarmTaskMetricBufferEntry,
            ): DockerSwarmResourceLatestMetric => {
              return {
                kind: "Task",
                externalId: e.taskExternalId,
                cpuPercent: e.cpuPercent,
                memoryBytes: e.memoryBytes,
                maxMemoryBytes: null,
                memoryPercent: e.memoryPercent,
                observedAt: e.observedAt,
              };
            },
          );
        await DockerSwarmResourceService.bulkUpdateLatestMetrics({
          projectId: data.projectId,
          dockerSwarmClusterId: new ObjectID(clusterIdStr),
          metrics,
        });
        selection.commit();
      } catch (err) {
        await selection.release();
        logger.warn(
          `Docker Swarm task metric writeback failed for cluster ${clusterIdStr}: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }
  }

  private static bufferDockerSnapshotMetric(data: {
    hostIdStr: string;
    metricName: string;
    metricUnit: string | undefined;
    datapoint: JSONObject;
    metricAttributes: Dictionary<AttributeType | Array<AttributeType>>;
    buffer: Map<string, Map<string, DockerContainerMetricBufferEntry>>;
  }): void {
    const valueFromInt: number | null = this.toNumberOrNull(
      data.datapoint["asInt"],
    );
    const valueFromDouble: number | null = this.toNumberOrNull(
      data.datapoint["asDouble"],
    );
    const rawValue: number | null = valueFromDouble ?? valueFromInt;
    if (rawValue === null) {
      return;
    }

    const ts: MetricTimestamp = this.safeParseUnixNano(
      data.datapoint["timeUnixNano"] as string | number | undefined,
      "docker snapshot timeUnixNano",
    );

    const attrs: Dictionary<AttributeType | Array<AttributeType>> =
      data.metricAttributes;
    const containerName: string = this.readSnapshotAttr(
      attrs,
      "resource.container.name",
    );
    if (!containerName) {
      return;
    }
    const containerId: string =
      this.readSnapshotAttr(attrs, "resource.container.id") ||
      this.readSnapshotAttr(attrs, "container.id");
    const imageName: string =
      this.readSnapshotAttr(attrs, "resource.container.image.name") ||
      this.readSnapshotAttr(attrs, "container.image.name");

    const isCpu: boolean = data.metricName === "container.cpu.utilization";
    const isMem: boolean = data.metricName === "container.memory.usage.total";

    this.foldDockerContainerSnapshot({
      buffer: data.buffer,
      hostIdStr: data.hostIdStr,
      containerName,
      containerId: containerId || null,
      imageName: imageName || null,
      cpuPercent: isCpu
        ? this.cpuValueToPercent(rawValue, data.metricUnit)
        : null,
      memoryBytes: isMem ? Math.max(0, Math.trunc(rawValue)) : null,
      observedAt: ts.date,
      labels: this.readContainerSnapshotLabels(attrs),
      startedAt: this.containerStartedAtFromUptime({
        metricName: data.metricName,
        metricUnit: data.metricUnit,
        value: rawValue,
        observedAt: ts.date,
      }),
    });
  }

  /*
   * The container labels the Docker / Podman agents copy onto every
   * docker_stats metric as resource attributes
   * (`container_labels_to_resource_attributes` -> `container.label.<key>`,
   * and older agents' `container_labels_to_metric_labels` -> `<key>`) —
   * only CONTAINER_CLASSIFIER_LABEL_KEYS, so no other resource attribute is
   * ever mistaken for a label. Null when none.
   */
  private static readContainerSnapshotLabels(
    attrs: Dictionary<AttributeType | Array<AttributeType>>,
  ): JSONObject | null {
    let labels: JSONObject | null = null;
    for (const key of CONTAINER_CLASSIFIER_LABEL_KEYS) {
      const value: string =
        this.readSnapshotAttr(
          attrs,
          `resource.${CONTAINER_LABEL_RESOURCE_ATTRIBUTE_PREFIX}${key}`,
        ) || this.readSnapshotAttr(attrs, `resource.${key}`);
      if (value) {
        labels = labels || {};
        labels[key] = value;
      }
    }
    return labels;
  }

  /*
   * When the container's current run started, from a container.uptime
   * point (seconds since start, as docker_stats reports it) and the
   * point's own time; null for any other metric or an unusable value.
   */
  private static containerStartedAtFromUptime(data: {
    metricName: string;
    metricUnit: string | undefined;
    value: number;
    observedAt: Date;
  }): Date | null {
    if (data.metricName !== "container.uptime") {
      return null;
    }
    const unit: string = (data.metricUnit || "s").trim();
    const scaleMs: number = unit === "ms" ? 1 : unit === "min" ? 60000 : 1000;
    const uptimeMs: number = data.value * scaleMs;
    const observedMs: number = data.observedAt.getTime();
    if (
      !Number.isFinite(uptimeMs) ||
      uptimeMs < 0 ||
      !Number.isFinite(observedMs)
    ) {
      return null;
    }
    return new Date(Math.round(observedMs - uptimeMs));
  }

  private static foldDockerContainerSnapshot(data: {
    buffer: Map<string, Map<string, DockerContainerMetricBufferEntry>>;
    hostIdStr: string;
    containerName: string;
    containerId: string | null;
    imageName: string | null;
    cpuPercent: number | null;
    memoryBytes: number | null;
    observedAt: Date;
    labels: JSONObject | null;
    startedAt: Date | null;
  }): void {
    let perHost: Map<string, DockerContainerMetricBufferEntry> | undefined =
      data.buffer.get(data.hostIdStr);
    if (!perHost) {
      perHost = new Map();
      data.buffer.set(data.hostIdStr, perHost);
    }
    const key: string = data.containerName;
    const existing: DockerContainerMetricBufferEntry | undefined =
      perHost.get(key);
    if (!existing) {
      perHost.set(key, {
        containerName: data.containerName,
        containerId: data.containerId,
        imageName: data.imageName,
        cpuPercent: data.cpuPercent,
        memoryBytes: data.memoryBytes,
        observedAt: data.observedAt,
        labels: data.labels ? { ...data.labels } : null,
        startedAt: data.startedAt,
      });
      return;
    }
    if (data.cpuPercent !== null && data.observedAt >= existing.observedAt) {
      existing.cpuPercent = data.cpuPercent;
    }
    if (data.memoryBytes !== null && data.observedAt >= existing.observedAt) {
      existing.memoryBytes = data.memoryBytes;
    }
    // Uptime points of one batch: the newest start wins (a restart mid-batch).
    if (
      data.startedAt &&
      (!existing.startedAt || data.startedAt > existing.startedAt)
    ) {
      existing.startedAt = data.startedAt;
    }
    if (data.labels) {
      existing.labels = { ...(existing.labels || {}), ...data.labels };
    }
    if (data.observedAt > existing.observedAt) {
      existing.observedAt = data.observedAt;
    }
    /*
     * Container ID and image name don't change for the lifetime of a
     * container; first-non-null wins so later metrics missing the
     * attribute don't blank the row.
     */
    if (data.containerId && !existing.containerId) {
      existing.containerId = data.containerId;
    }
    if (data.imageName && !existing.imageName) {
      existing.imageName = data.imageName;
    }
  }

  private static async flushDockerSnapshotBuffer(data: {
    projectId: ObjectID;
    buffer: Map<string, Map<string, DockerContainerMetricBufferEntry>>;
  }): Promise<void> {
    if (data.buffer.size === 0) {
      return;
    }
    for (const [hostIdStr, byKey] of data.buffer.entries()) {
      if (byKey.size === 0) {
        continue;
      }
      const selection: SnapshotThrottleSelection<DockerContainerMetricBufferEntry> =
        await IngestSnapshotThrottle.filterDueItems({
          namespace: "docker-container",
          items: Array.from(byKey.values()),
          getEntityKey: (e: DockerContainerMetricBufferEntry): string => {
            return `${hostIdStr}:${e.containerName}`;
          },
          getFingerprint: (e: DockerContainerMetricBufferEntry): string => {
            return IngestSnapshotThrottle.computeFingerprint([
              e.containerId,
              e.imageName,
              e.labels,
              e.startedAt,
            ]);
          },
        });
      if (selection.dueItems.length === 0) {
        continue;
      }
      try {
        const containers: Array<ParsedDockerContainer> = selection.dueItems.map(
          (e: DockerContainerMetricBufferEntry): ParsedDockerContainer => {
            return {
              containerName: e.containerName,
              containerId: e.containerId,
              imageName: e.imageName,
              state: "running",
              cpuPercent: e.cpuPercent,
              memoryBytes: e.memoryBytes,
              observedAt: e.observedAt,
              labels: e.labels,
              startedAt: e.startedAt,
            };
          },
        );
        await this.writeForDiscoveredResource({
          kind: DiscoveredResourceKinds.DockerHost,
          id: hostIdStr,
          write: async (dockerHostId: ObjectID): Promise<void> => {
            await DockerResourceService.bulkUpsertContainers({
              projectId: data.projectId,
              dockerHostId,
              containers,
            });
          },
        });
        selection.commit();
      } catch (err) {
        await selection.release();
        logger.warn(
          `Docker snapshot writeback failed for host ${hostIdStr}: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }
  }

  /*
   * Match a Podman container metric to its row, fold the latest CPU
   * or memory point into the per-host buffer. Identical pattern to
   * the K8s buffering, but Podman has no separate inventory snapshot
   * stream — every metric flush both creates and updates rows in
   * one ON-CONFLICT statement.
   */
  private static bufferPodmanSnapshotMetric(data: {
    hostIdStr: string;
    metricName: string;
    metricUnit: string | undefined;
    datapoint: JSONObject;
    metricAttributes: Dictionary<AttributeType | Array<AttributeType>>;
    buffer: Map<string, Map<string, PodmanContainerMetricBufferEntry>>;
  }): void {
    const valueFromInt: number | null = this.toNumberOrNull(
      data.datapoint["asInt"],
    );
    const valueFromDouble: number | null = this.toNumberOrNull(
      data.datapoint["asDouble"],
    );
    const rawValue: number | null = valueFromDouble ?? valueFromInt;
    if (rawValue === null) {
      return;
    }

    const ts: MetricTimestamp = this.safeParseUnixNano(
      data.datapoint["timeUnixNano"] as string | number | undefined,
      "podman snapshot timeUnixNano",
    );

    const attrs: Dictionary<AttributeType | Array<AttributeType>> =
      data.metricAttributes;
    const containerName: string = this.readSnapshotAttr(
      attrs,
      "resource.container.name",
    );
    if (!containerName) {
      return;
    }
    const containerId: string =
      this.readSnapshotAttr(attrs, "resource.container.id") ||
      this.readSnapshotAttr(attrs, "container.id");
    const imageName: string =
      this.readSnapshotAttr(attrs, "resource.container.image.name") ||
      this.readSnapshotAttr(attrs, "container.image.name");

    const isCpu: boolean = data.metricName === "container.cpu.utilization";
    const isMem: boolean = data.metricName === "container.memory.usage.total";

    this.foldPodmanContainerSnapshot({
      buffer: data.buffer,
      hostIdStr: data.hostIdStr,
      containerName,
      containerId: containerId || null,
      imageName: imageName || null,
      cpuPercent: isCpu
        ? this.cpuValueToPercent(rawValue, data.metricUnit)
        : null,
      memoryBytes: isMem ? Math.max(0, Math.trunc(rawValue)) : null,
      observedAt: ts.date,
      labels: this.readContainerSnapshotLabels(attrs),
      startedAt: this.containerStartedAtFromUptime({
        metricName: data.metricName,
        metricUnit: data.metricUnit,
        value: rawValue,
        observedAt: ts.date,
      }),
    });
  }

  private static foldPodmanContainerSnapshot(data: {
    buffer: Map<string, Map<string, PodmanContainerMetricBufferEntry>>;
    hostIdStr: string;
    containerName: string;
    containerId: string | null;
    imageName: string | null;
    cpuPercent: number | null;
    memoryBytes: number | null;
    observedAt: Date;
    labels: JSONObject | null;
    startedAt: Date | null;
  }): void {
    let perHost: Map<string, PodmanContainerMetricBufferEntry> | undefined =
      data.buffer.get(data.hostIdStr);
    if (!perHost) {
      perHost = new Map();
      data.buffer.set(data.hostIdStr, perHost);
    }
    const key: string = data.containerName;
    const existing: PodmanContainerMetricBufferEntry | undefined =
      perHost.get(key);
    if (!existing) {
      perHost.set(key, {
        containerName: data.containerName,
        containerId: data.containerId,
        imageName: data.imageName,
        cpuPercent: data.cpuPercent,
        memoryBytes: data.memoryBytes,
        observedAt: data.observedAt,
        labels: data.labels ? { ...data.labels } : null,
        startedAt: data.startedAt,
      });
      return;
    }
    if (data.cpuPercent !== null && data.observedAt >= existing.observedAt) {
      existing.cpuPercent = data.cpuPercent;
    }
    if (data.memoryBytes !== null && data.observedAt >= existing.observedAt) {
      existing.memoryBytes = data.memoryBytes;
    }
    // Uptime points of one batch: the newest start wins (a restart mid-batch).
    if (
      data.startedAt &&
      (!existing.startedAt || data.startedAt > existing.startedAt)
    ) {
      existing.startedAt = data.startedAt;
    }
    if (data.labels) {
      existing.labels = { ...(existing.labels || {}), ...data.labels };
    }
    if (data.observedAt > existing.observedAt) {
      existing.observedAt = data.observedAt;
    }
    /*
     * Container ID and image name don't change for the lifetime of a
     * container; first-non-null wins so later metrics missing the
     * attribute don't blank the row.
     */
    if (data.containerId && !existing.containerId) {
      existing.containerId = data.containerId;
    }
    if (data.imageName && !existing.imageName) {
      existing.imageName = data.imageName;
    }
  }

  private static async flushPodmanSnapshotBuffer(data: {
    projectId: ObjectID;
    buffer: Map<string, Map<string, PodmanContainerMetricBufferEntry>>;
  }): Promise<void> {
    if (data.buffer.size === 0) {
      return;
    }
    for (const [hostIdStr, byKey] of data.buffer.entries()) {
      if (byKey.size === 0) {
        continue;
      }
      const selection: SnapshotThrottleSelection<PodmanContainerMetricBufferEntry> =
        await IngestSnapshotThrottle.filterDueItems({
          namespace: "podman-container",
          items: Array.from(byKey.values()),
          getEntityKey: (e: PodmanContainerMetricBufferEntry): string => {
            return `${hostIdStr}:${e.containerName}`;
          },
          getFingerprint: (e: PodmanContainerMetricBufferEntry): string => {
            return IngestSnapshotThrottle.computeFingerprint([
              e.containerId,
              e.imageName,
              e.labels,
              e.startedAt,
            ]);
          },
        });
      if (selection.dueItems.length === 0) {
        continue;
      }
      try {
        const containers: Array<ParsedPodmanContainer> = selection.dueItems.map(
          (e: PodmanContainerMetricBufferEntry): ParsedPodmanContainer => {
            return {
              containerName: e.containerName,
              containerId: e.containerId,
              imageName: e.imageName,
              state: "running",
              cpuPercent: e.cpuPercent,
              memoryBytes: e.memoryBytes,
              observedAt: e.observedAt,
              labels: e.labels,
              startedAt: e.startedAt,
            };
          },
        );
        await this.writeForDiscoveredResource({
          kind: DiscoveredResourceKinds.PodmanHost,
          id: hostIdStr,
          write: async (podmanHostId: ObjectID): Promise<void> => {
            await PodmanResourceService.bulkUpsertContainers({
              projectId: data.projectId,
              podmanHostId,
              containers,
            });
          },
        });
        selection.commit();
      } catch (err) {
        await selection.release();
        logger.warn(
          `Podman snapshot writeback failed for host ${hostIdStr}: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }
  }

  /*
   * Whether `incoming` should replace `existing` for one field of one
   * instance. Rank first (task-level beats container-level, whichever
   * arrived first), then the newer-or-equal timestamp among equals — the
   * `>=` keeps the last point of a same-timestamp run, exactly as before
   * ranks existed.
   */
  private static shouldReplaceCloudSnapshotSample(
    existing: CloudSnapshotSample | null,
    incoming: CloudSnapshotSample,
  ): boolean {
    if (!existing) {
      return true;
    }
    if (incoming.rank !== existing.rank) {
      return incoming.rank > existing.rank;
    }
    return incoming.observedAt >= existing.observedAt;
  }

  /*
   * Buffer the latest CPU / memory point for a managed-compute instance so
   * multiple datapoints across a batch collapse into a single
   * CloudResourceInstance upsert. The instance name is resolved through
   * the same fallback chain the resource-attribute walk in
   * OtelIngestBaseService uses (with the `resource.` prefix this merged
   * attribute map carries), so the point lands on the row that walk
   * created rather than on a second row nobody links to. Best-effort —
   * anything unparseable is skipped without affecting ClickHouse ingest.
   */
  private static bufferCloudResourceSnapshotMetric(data: {
    cloudResourceIdStr: string;
    metricName: string;
    metricUnit: string | undefined;
    datapoint: JSONObject;
    metricAttributes: Dictionary<AttributeType | Array<AttributeType>>;
    buffer: Map<string, Map<string, CloudResourceInstanceMetricBufferEntry>>;
  }): void {
    const spec: CloudSnapshotMetricSpec | undefined =
      CLOUD_SNAPSHOT_METRICS.get(data.metricName);
    if (!spec) {
      return;
    }

    const valueFromInt: number | null = this.toNumberOrNull(
      data.datapoint["asInt"],
    );
    const valueFromDouble: number | null = this.toNumberOrNull(
      data.datapoint["asDouble"],
    );
    const rawValue: number | null = valueFromDouble ?? valueFromInt;
    if (rawValue === null) {
      return;
    }

    const instanceName: string | null = resolveCloudInstanceName(
      (key: string): string | null => {
        return this.readSnapshotAttr(data.metricAttributes, `resource.${key}`);
      },
    );
    if (!instanceName) {
      return;
    }

    const ts: MetricTimestamp = this.safeParseUnixNano(
      data.datapoint["timeUnixNano"] as string | number | undefined,
      "cloud snapshot timeUnixNano",
    );

    let perResource:
      | Map<string, CloudResourceInstanceMetricBufferEntry>
      | undefined = data.buffer.get(data.cloudResourceIdStr);
    if (!perResource) {
      perResource = new Map();
      data.buffer.set(data.cloudResourceIdStr, perResource);
    }

    let entry: CloudResourceInstanceMetricBufferEntry | undefined =
      perResource.get(instanceName);
    if (!entry) {
      entry = { instanceName, cpu: null, memory: null };
      perResource.set(instanceName, entry);
    }

    /*
     * *.cpu.utilized is a percentage already — the awsecscontainermetrics
     * receiver labels it "Percent", but the unit is deliberately NOT
     * consulted, because a collector-side unit rewrite must never turn a
     * 37 % task into a 3700 % one. *.memory.utilized is megabytes; the
     * CloudResourceInstance column is bytes, so scale (truncated —
     * fractional bytes do not exist). Negatives are clamped: a gauge
     * cannot be below zero, and the column is unsigned in spirit.
     */
    switch (spec.kind) {
      case "cpuPercent": {
        const sample: CloudSnapshotSample = {
          value: rawValue,
          rank: spec.rank,
          observedAt: ts.date,
        };
        if (this.shouldReplaceCloudSnapshotSample(entry.cpu, sample)) {
          entry.cpu = sample;
        }
        return;
      }
      case "cpuRatio": {
        const sample: CloudSnapshotSample = {
          value: this.cpuValueToPercent(rawValue, data.metricUnit),
          rank: spec.rank,
          observedAt: ts.date,
        };
        if (this.shouldReplaceCloudSnapshotSample(entry.cpu, sample)) {
          entry.cpu = sample;
        }
        return;
      }
      case "memoryMegabytes": {
        const sample: CloudSnapshotSample = {
          value: Math.max(0, Math.trunc(rawValue * 1024 * 1024)),
          rank: spec.rank,
          observedAt: ts.date,
        };
        if (this.shouldReplaceCloudSnapshotSample(entry.memory, sample)) {
          entry.memory = sample;
        }
        return;
      }
      case "memoryBytes": {
        const sample: CloudSnapshotSample = {
          value: Math.max(0, Math.trunc(rawValue)),
          rank: spec.rank,
          observedAt: ts.date,
        };
        if (this.shouldReplaceCloudSnapshotSample(entry.memory, sample)) {
          entry.memory = sample;
        }
        return;
      }
    }
  }

  private static async flushCloudResourceSnapshotBuffer(data: {
    projectId: ObjectID;
    buffer: Map<string, Map<string, CloudResourceInstanceMetricBufferEntry>>;
  }): Promise<void> {
    if (data.buffer.size === 0) {
      return;
    }
    for (const [cloudResourceIdStr, byInstance] of data.buffer.entries()) {
      if (byInstance.size === 0) {
        continue;
      }
      const selection: SnapshotThrottleSelection<CloudResourceInstanceMetricBufferEntry> =
        await IngestSnapshotThrottle.filterDueItems({
          namespace: "cloud-resource-instance",
          items: Array.from(byInstance.values()),
          getEntityKey: (e: CloudResourceInstanceMetricBufferEntry): string => {
            return `${cloudResourceIdStr}:${e.instanceName}`;
          },
          getFingerprint: (
            e: CloudResourceInstanceMetricBufferEntry,
          ): string => {
            return IngestSnapshotThrottle.computeFingerprint([
              e.cpu !== null,
              e.memory !== null,
            ]);
          },
        });
      if (selection.dueItems.length === 0) {
        continue;
      }
      try {
        // The id this flush writes against: see writeForDiscoveredResource.
        let liveIdStr: string = cloudResourceIdStr;
        for (const e of selection.dueItems) {
          liveIdStr = await this.writeForDiscoveredResource({
            kind: DiscoveredResourceKinds.CloudResource,
            id: liveIdStr,
            write: async (cloudResourceId: ObjectID): Promise<void> => {
              await CloudResourceInstanceService.recordInstance({
                projectId: data.projectId,
                cloudResourceId,
                instanceName: e.instanceName,
                cpuPercent: e.cpu ? e.cpu.value : undefined,
                memoryBytes: e.memory ? e.memory.value : undefined,
              });
            },
          });
        }
        selection.commit();
      } catch (err) {
        await selection.release();
        logger.warn(
          `Cloud resource instance snapshot writeback failed for ${cloudResourceIdStr}: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }
  }

  /*
   * Record a Proxmox VE native-push node-status push and, when this node
   * may report, append pve_up = 0 reports for the siblings that have
   * stopped reporting (see ProxmoxNativeNodeLiveness). Collects what was
   * reported per cluster for the inventory flush. Never throws: on any
   * failure the push is ingested exactly as it came.
   */
  private static async appendProxmoxSilentNodeReports(data: {
    projectId: ObjectID;
    proxmoxClusterId: ObjectID;
    resourceMetric: JSONObject;
    reports: Map<string, ProxmoxSilentNodeReport>;
  }): Promise<void> {
    if (!isProxmoxSilentNodeDetectionEnabled()) {
      return;
    }
    try {
      const status: {
        nodeName: string;
        timeUnixNanos: Array<JSONValue>;
      } | null = readProxmoxNativeNodeStatus(data.resourceMetric);
      if (!status) {
        return;
      }

      /*
       * The earliest of the node's own points: the silence check compares
       * sibling rows against it, so the earliest is the cautious choice.
       */
      let reporterTimeMs: number | null = null;
      for (const timeUnixNano of status.timeUnixNanos) {
        if (
          typeof timeUnixNano !== "string" &&
          typeof timeUnixNano !== "number"
        ) {
          continue;
        }
        const ms: number = OneUptimeDate.fromUnixNano(timeUnixNano).getTime();
        if (
          Number.isFinite(ms) &&
          (reporterTimeMs === null || ms < reporterTimeMs)
        ) {
          reporterTimeMs = ms;
        }
      }
      if (reporterTimeMs === null) {
        reporterTimeMs = OneUptimeDate.getCurrentDate().getTime();
      }

      const decision: ProxmoxSilentNodeDecision | null =
        await recordProxmoxNodePushAndFindSilentNodes({
          projectId: data.projectId,
          proxmoxClusterId: data.proxmoxClusterId,
          selfNode: status.nodeName,
          reporterTimeMs,
          loadRoster: (roster: {
            projectId: ObjectID;
            proxmoxClusterId: ObjectID;
          }): Promise<Array<ProxmoxRosterNode>> => {
            return ProxmoxResourceService.getNodeRoster(roster);
          },
        });
      if (!decision) {
        return;
      }

      appendProxmoxSiblingReportsInPlace(data.resourceMetric, {
        silentNodes: decision.silentNodes,
        reporterCount: decision.reporterCount,
        timeUnixNanos: status.timeUnixNanos,
      });

      const clusterIdStr: string = data.proxmoxClusterId.toString();
      const silentBefore: Date = new Date(
        reporterTimeMs - PROXMOX_NODE_SILENCE_MS,
      );
      const existing: ProxmoxSilentNodeReport | undefined =
        data.reports.get(clusterIdStr);
      if (existing) {
        decision.silentNodes.forEach((nodeName: string) => {
          existing.nodeNames.add(nodeName);
        });
        if (silentBefore < existing.silentBefore) {
          existing.silentBefore = silentBefore;
        }
      } else {
        data.reports.set(clusterIdStr, {
          nodeNames: new Set(decision.silentNodes),
          silentBefore,
        });
      }
    } catch (err) {
      logger.warn(
        `Proxmox silent-node report failed for cluster ${data.proxmoxClusterId.toString()}: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
  }

  /*
   * Turn reported nodes Offline in the inventory. Every live node reports
   * on every push (~every 10 s), so the write is fenced to once per
   * 30 s per cluster and set of nodes; the UPDATE itself is a no-op for
   * rows already marked. Never throws.
   */
  private static async markProxmoxSilentNodesOffline(data: {
    projectId: ObjectID;
    proxmoxClusterId: ObjectID;
    report: ProxmoxSilentNodeReport;
  }): Promise<void> {
    try {
      const nodeNames: Array<string> = Array.from(data.report.nodeNames).sort();
      const fingerprint: string = crypto
        .createHash("sha1")
        .update(nodeNames.join("\n"))
        .digest("hex");
      const acquired: boolean = await GlobalCache.setStringIfNotExists(
        "proxmox-silent-node-mark",
        `${data.proxmoxClusterId.toString()}:${fingerprint}`,
        "1",
        { expiresInSeconds: 30 },
      );
      if (!acquired) {
        return;
      }
      await ProxmoxResourceService.markNodesNotReporting({
        projectId: data.projectId,
        proxmoxClusterId: data.proxmoxClusterId,
        nodeNames,
        silentBefore: data.report.silentBefore,
        markedAt: OneUptimeDate.getCurrentDate(),
      });
    } catch (err) {
      logger.warn(
        `Proxmox silent-node inventory write failed for cluster ${data.proxmoxClusterId.toString()}: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
  }

  /*
   * A cluster reporting over the Proxmox VE native push: take all of its
   * Node rows into the native-push keep, so a node that was already down
   * under the agent (or before the flag existed) stays on the roster and
   * gets reported (ProxmoxResourceService.adoptNodesAsNativePush). The
   * UPDATE only touches rows not yet flagged, and is fenced to once per
   * 10 minutes per cluster; without Redis it simply runs, and when it
   * fails the fence is released so the next push retries. Never throws.
   */
  private static async adoptProxmoxNodesAsNativePush(data: {
    projectId: ObjectID;
    proxmoxClusterId: ObjectID;
    seenUpTo: Date;
  }): Promise<void> {
    const fenceNamespace: string = "proxmox-native-adopt";
    const fenceKey: string = data.proxmoxClusterId.toString();
    let fenced: boolean = false;
    try {
      let acquired: boolean = true;
      try {
        acquired = await GlobalCache.setStringIfNotExists(
          fenceNamespace,
          fenceKey,
          "1",
          { expiresInSeconds: 600 },
        );
        fenced = acquired;
      } catch {
        acquired = true;
      }
      if (!acquired) {
        return;
      }
      await ProxmoxResourceService.adoptNodesAsNativePush(data);
    } catch (err) {
      if (fenced) {
        await GlobalCache.deleteKey(fenceNamespace, fenceKey).catch(() => {
          // The fence expires on its own.
        });
      }
      logger.warn(
        `Proxmox native-push node adoption failed for cluster ${data.proxmoxClusterId.toString()}: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
  }

  /*
   * Drain the Proxmox buffers: inventory upsert + latest-metric
   * mirror, then the ProxmoxCluster snapshot columns. The count
   * columns are computed from the SAME buffer the inventory rows were
   * upserted from — single-source rule, so list-page counts and
   * sidebar badges can never drift (K8s badge-drift lesson). Failures
   * are logged and swallowed: snapshots are best-effort and must never
   * affect ClickHouse ingest.
   */
  /*
   * The counts a cloud in summary mode keeps in place of a series per instance, through the same
   * ingest as everything else, so its bill and retention are the cloud's. Best effort: the rows
   * are already written, and the next round says the same.
   */
  private static async writeOpenStackSummarySeries(data: {
    projectId: ObjectID;
    openStackCloudId: ObjectID;
  }): Promise<void> {
    const resourceMetrics: JSONArray | null =
      await OpenStackSummaryMode.getSeriesIfDue(data);

    if (resourceMetrics) {
      await MetricsQueueService.addMetricIngestJob({
        projectId: data.projectId,
        body: { resourceMetrics: resourceMetrics },
        headers: {},
        productType: ProductType.Metrics,
        bodyIsPlainJson: true,
      } as unknown as TelemetryRequest);
    }
  }

  /*
   * Write what one batch said about each OpenStack cloud, then recount the cloud
   * from its inventory. A batch only ever holds one service of one region, so its
   * own counts would flip with every scrape. A failure here costs one snapshot of
   * the inventory and never the telemetry itself.
   */
  private static async flushOpenStackSnapshotBuffers(data: {
    projectId: ObjectID;
    resourceBuffer: Map<string, Map<string, OpenStackResourceBufferEntry>>;
  }): Promise<void> {
    for (const [cloudIdStr, byKey] of data.resourceBuffer) {
      const finishedEntries: Array<OpenStackResourceBufferEntry> =
        finishOpenStackBatch(byKey.values());
      const selection: SnapshotThrottleSelection<OpenStackResourceBufferEntry> =
        await IngestSnapshotThrottle.filterDueItems({
          namespace: "openstack-resource",
          items: finishedEntries,
          getEntityKey: (finished: OpenStackResourceBufferEntry): string => {
            return `${cloudIdStr}:${finished.kind}:${finished.externalId}`;
          },
          getFingerprint: (finished: OpenStackResourceBufferEntry): string => {
            return IngestSnapshotThrottle.computeFingerprint([
              finished.name,
              finished.regionName,
              finished.availabilityZone,
              finished.hypervisorName,
              finished.openStackProjectId,
              finished.status,
              finished.adminState,
              finished.disabledReason,
              finished.facts,
            ]);
          },
        });
      if (selection.dueItems.length === 0) {
        continue;
      }
      try {
        const resources: Array<ParsedOpenStackResource> =
          selection.dueItems.map((finished: OpenStackResourceBufferEntry) => {
            return {
              kind: finished.kind,
              externalId: finished.externalId,
              name: finished.name,
              regionName: finished.regionName,
              availabilityZone: finished.availabilityZone,
              hypervisorName: finished.hypervisorName,
              openStackProjectId: finished.openStackProjectId,
              status: finished.status,
              adminState: finished.adminState,
              disabledReason: finished.disabledReason,
              vcpuCapacity: finished.vcpuCapacity,
              vcpuAllocated: finished.vcpuAllocated,
              memoryCapacityBytes: finished.memoryCapacityBytes,
              memoryAllocatedBytes: finished.memoryAllocatedBytes,
              diskCapacityBytes: finished.diskCapacityBytes,
              diskAllocatedBytes: finished.diskAllocatedBytes,
              instanceCount: finished.instanceCount,
              facts: finished.facts,
              lastSeenAt: finished.observedAt,
            };
          });

        await this.writeForDiscoveredResource({
          kind: DiscoveredResourceKinds.OpenStackCloud,
          id: cloudIdStr,
          write: async (openStackCloudId: ObjectID): Promise<void> => {
            await OpenStackResourceService.bulkUpsert({
              projectId: data.projectId,
              openStackCloudId,
              resources,
            });

            await OpenStackResourceService.reconcileHypervisorStates({
              projectId: data.projectId,
              openStackCloudId,
              shortHostNames: getOpenStackHostsToReconcile(selection.dueItems),
            });

            await OpenStackResourceService.reconcileHypervisorCapacity({
              projectId: data.projectId,
              openStackCloudId,
              hypervisorNames: getOpenStackHostsWithPartReadings(
                selection.dueItems,
              ),
            });

            await OpenStackResourceService.forgetAgentsOfRouters({
              projectId: data.projectId,
              openStackCloudId,
              routers: getOpenStackRoutersWithoutAgents(selection.dueItems),
            });

            if (hasOpenStackContainerClusterProjectToJoin(selection.dueItems)) {
              await OpenStackResourceService.reconcileContainerClusterProjects({
                projectId: data.projectId,
                openStackCloudId,
              });
            }

            // A part this scrape just told the inventory about may have an event waiting.
            await OpenStackEventRecorder.applyPendingStateChanges({
              projectId: data.projectId,
              cloudId: openStackCloudId,
            });

            /*
             * A large cloud arrives in many batches, and each would recount every row. Its
             * numbers do not change that fast, and the heartbeat still says it is reporting.
             */
            if (!OpenStackSummaryMode.isRecountDue(openStackCloudId)) {
              await OpenStackCloudService.updateLastSeen(openStackCloudId);
              return;
            }

            const summary: OpenStackInventorySummary =
              await OpenStackResourceService.getInventorySummary({
                projectId: data.projectId,
                openStackCloudId,
              });

            OpenStackSummaryMode.noteRecount(
              openStackCloudId,
              summary.instanceCount,
            );

            await OpenStackCloudService.updateLastSeen(
              openStackCloudId,
              summary,
            );

            await this.writeOpenStackSummarySeries({
              projectId: data.projectId,
              openStackCloudId,
            });
          },
        });
        selection.commit();
      } catch (err) {
        await selection.release();
        logger.warn(
          `OpenStack snapshot writeback failed for cloud ${cloudIdStr}: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }
  }

  /*
   * After the rows above, so a scrape's `_up` has reached its row first. A scrape that read nothing
   * has no rows in the batch, on a cloud that has never run the service, and that is every empty
   * answer most clouds ever send: one small UPDATE per service, which finds nothing to change.
   */
  private static async flushOpenStackOptionalServiceScrapes(data: {
    projectId: ObjectID;
    scrapes: Map<string, Map<string, OpenStackOptionalServiceScrape>>;
  }): Promise<void> {
    for (const [cloudIdStr, byKey] of data.scrapes) {
      const selection: SnapshotThrottleSelection<OpenStackOptionalServiceScrape> =
        await IngestSnapshotThrottle.filterDueItems({
          namespace: "openstack-optional-scrape",
          items: Array.from(byKey.values()),
          getEntityKey: (scrape: OpenStackOptionalServiceScrape): string => {
            return `${cloudIdStr}:${scrape.service}:${scrape.regionName || ""}`;
          },
          getFingerprint: (scrape: OpenStackOptionalServiceScrape): string => {
            return IngestSnapshotThrottle.computeFingerprint([
              scrape.answered,
              scrape.samples !== null && scrape.samples > 0,
            ]);
          },
        });
      if (selection.dueItems.length === 0) {
        continue;
      }
      try {
        await this.writeForDiscoveredResource({
          kind: DiscoveredResourceKinds.OpenStackCloud,
          id: cloudIdStr,
          write: async (openStackCloudId: ObjectID): Promise<void> => {
            await OpenStackResourceService.recordOptionalServiceScrapes({
              projectId: data.projectId,
              openStackCloudId,
              scrapes: selection.dueItems,
            });
          },
        });
        selection.commit();
      } catch (err) {
        await selection.release();
        logger.warn(
          `OpenStack service scrape writeback failed for cloud ${cloudIdStr}: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }
  }

  private static async flushProxmoxSnapshotBuffers(data: {
    projectId: ObjectID;
    resourceBuffer: Map<string, Map<string, ProxmoxResourceBufferEntry>>;
    clusterBuffer: Map<string, ProxmoxClusterSnapshotBufferEntry>;
    silentNodeReports?: Map<string, ProxmoxSilentNodeReport> | undefined;
  }): Promise<void> {
    const clusterIdStrs: Set<string> = new Set<string>([
      ...data.resourceBuffer.keys(),
      ...data.clusterBuffer.keys(),
      ...(data.silentNodeReports?.keys() || []),
    ]);

    for (const clusterIdStr of clusterIdStrs) {
      // The id this flush writes against: see writeForDiscoveredResource.
      let liveIdStr: string = clusterIdStr;
      const byKey: Map<string, ProxmoxResourceBufferEntry> | undefined =
        data.resourceBuffer.get(clusterIdStr);
      /*
       * What the batch read about each resource, and what only a node's own
       * scrape said - a guest's start-on-boot flag - for guests it read
       * nothing else about. The second keeps coming from the nodes still up
       * while the cluster cannot be read, so it is written as configuration
       * only: never a row's lastSeenAt, its latest-metric mirror or a count
       * (issue #7439; ProxmoxResourceBufferEntry.reportsStatus).
       */
      const allEntries: Array<ProxmoxResourceBufferEntry> = byKey
        ? Array.from(byKey.values())
        : [];
      const entries: Array<ProxmoxResourceBufferEntry> = allEntries.filter(
        (e: ProxmoxResourceBufferEntry): boolean => {
          return e.reportsStatus;
        },
      );
      const configOnlyEntries: Array<ProxmoxResourceBufferEntry> =
        allEntries.filter((e: ProxmoxResourceBufferEntry): boolean => {
          return !e.reportsStatus;
        });
      const snap: ProxmoxClusterSnapshotBufferEntry | undefined =
        data.clusterBuffer.get(clusterIdStr);

      if (entries.length > 0) {
        const selection: SnapshotThrottleSelection<ProxmoxResourceBufferEntry> =
          await IngestSnapshotThrottle.filterDueItems({
            namespace: "proxmox-resource",
            items: entries,
            getEntityKey: (e: ProxmoxResourceBufferEntry): string => {
              return `${clusterIdStr}:${e.kind}:${e.externalId}`;
            },
            getFingerprint: (e: ProxmoxResourceBufferEntry): string => {
              return IngestSnapshotThrottle.computeFingerprint([
                e.name,
                e.vmid,
                e.guestType,
                e.parentNodeName,
                e.isUp,
                e.haState,
                e.onboot,
                computeProxmoxGuestBackedUp(e, snap),
                e.isTemplate,
                e.tags,
                e.lockState,
                e.cpuCount,
                e.storageType,
                e.storageContent,
                e.isShared,
                e.subscriptionLevel,
                Boolean(snap?.countsFromInventory),
              ]);
            },
          });
        if (selection.dueItems.length > 0) {
          try {
            const resources: Array<ParsedProxmoxResource> =
              selection.dueItems.map((e: ProxmoxResourceBufferEntry) => {
                return {
                  kind: e.kind,
                  externalId: e.externalId,
                  name: e.name,
                  vmid: e.vmid,
                  guestType: e.guestType,
                  parentNodeName: e.parentNodeName,
                  isUp: e.isUp,
                  haState: e.haState,
                  onboot: e.onboot,
                  isBackedUp: computeProxmoxGuestBackedUp(e, snap),
                  uptimeSeconds: e.uptimeSeconds,
                  isTemplate: e.isTemplate,
                  tags: e.tags,
                  lockState: e.lockState,
                  cpuCount: e.cpuCount,
                  storageType: e.storageType,
                  storageContent: e.storageContent,
                  isShared: e.isShared,
                  subscriptionLevel: e.subscriptionLevel,
                  lastSeenAt: e.observedAt,
                };
              });
            liveIdStr = await this.writeForDiscoveredResource({
              kind: DiscoveredResourceKinds.ProxmoxCluster,
              id: liveIdStr,
              write: async (proxmoxClusterId: ObjectID): Promise<void> => {
                await ProxmoxResourceService.bulkUpsert({
                  projectId: data.projectId,
                  proxmoxClusterId,
                  resources,
                  // A native push is exactly the batch that counts from inventory.
                  isNativePush: Boolean(snap?.countsFromInventory),
                });
              },
            });

            if (snap?.countsFromInventory) {
              await this.adoptProxmoxNodesAsNativePush({
                projectId: data.projectId,
                proxmoxClusterId: new ObjectID(liveIdStr),
                seenUpTo: selection.dueItems.reduce(
                  (newest: Date, e: ProxmoxResourceBufferEntry) => {
                    return e.observedAt > newest ? e.observedAt : newest;
                  },
                  selection.dueItems[0]!.observedAt,
                ),
              });
            }

            const metrics: Array<ProxmoxResourceLatestMetric> =
              selection.dueItems.map((e: ProxmoxResourceBufferEntry) => {
                return {
                  kind: e.kind,
                  externalId: e.externalId,
                  cpuPercent: e.latestCpuPercent,
                  memoryBytes: e.latestMemoryBytes,
                  maxMemoryBytes: e.maxMemoryBytes,
                  memoryPercent:
                    e.latestMemoryBytes !== null &&
                    e.maxMemoryBytes !== null &&
                    e.maxMemoryBytes > 0
                      ? (e.latestMemoryBytes / e.maxMemoryBytes) * 100
                      : null,
                  diskBytes: e.latestDiskBytes,
                  maxDiskBytes: e.maxDiskBytes,
                  observedAt: e.observedAt,
                };
              });
            await ProxmoxResourceService.bulkUpdateLatestMetrics({
              projectId: data.projectId,
              proxmoxClusterId: new ObjectID(liveIdStr),
              metrics,
            });
            selection.commit();
          } catch (err) {
            await selection.release();
            logger.warn(
              `Proxmox snapshot writeback (inventory) failed for cluster ${clusterIdStr}: ${err instanceof Error ? err.message : String(err)}`,
            );
          }
        }
      }

      if (configOnlyEntries.length > 0) {
        const configSelection: SnapshotThrottleSelection<ProxmoxResourceBufferEntry> =
          await IngestSnapshotThrottle.filterDueItems({
            namespace: "proxmox-config-only",
            items: configOnlyEntries,
            getEntityKey: (e: ProxmoxResourceBufferEntry): string => {
              return `${clusterIdStr}:${e.kind}:${e.externalId}`;
            },
            getFingerprint: (e: ProxmoxResourceBufferEntry): string => {
              return IngestSnapshotThrottle.computeFingerprint([
                e.onboot,
                e.parentNodeName,
              ]);
            },
          });
        if (configSelection.dueItems.length > 0) {
          try {
            await ProxmoxResourceService.bulkUpdateStartOnBoot({
              projectId: data.projectId,
              proxmoxClusterId: new ObjectID(liveIdStr),
              resources: configSelection.dueItems.map(
                (e: ProxmoxResourceBufferEntry) => {
                  return {
                    kind: e.kind,
                    externalId: e.externalId,
                    onboot: e.onboot,
                    parentNodeName: e.parentNodeName,
                  };
                },
              ),
            });
            configSelection.commit();
          } catch (err) {
            await configSelection.release();
            logger.warn(
              `Proxmox snapshot writeback (start-on-boot) failed for cluster ${clusterIdStr}: ${err instanceof Error ? err.message : String(err)}`,
            );
          }
        }
      }

      /*
       * What the task log says about the stopped guests, as the Proxmox AI
       * agent read it (#10017): who or what stopped each one, and when. A
       * fact about the guests, never their status or the cluster being read,
       * so it moves no lastSeenAt and no count.
       */
      if (snap && snap.guestPowerTasks.size > 0) {
        try {
          await ProxmoxResourceService.recordGuestPowerTasks({
            projectId: data.projectId,
            proxmoxClusterId: new ObjectID(liveIdStr),
            readings: Array.from(snap.guestPowerTasks.values()),
          });
        } catch (err) {
          logger.warn(
            `Proxmox snapshot writeback (guest power tasks) failed for cluster ${clusterIdStr}: ${err instanceof Error ? err.message : String(err)}`,
          );
        }
      }

      /*
       * Nodes the live siblings reported as not reporting turn Offline —
       * before the recount below, so onlineNodeCount drops in this flush.
       */
      const silentNodeReport: ProxmoxSilentNodeReport | undefined =
        data.silentNodeReports?.get(clusterIdStr);
      if (silentNodeReport) {
        await this.markProxmoxSilentNodesOffline({
          projectId: data.projectId,
          proxmoxClusterId: new ObjectID(liveIdStr),
          report: silentNodeReport,
        });
      }

      try {
        /*
         * Counts are only written when the batch carried the matching
         * identity series — never zero a count on a partial batch
         * (deriveProxmoxClusterSnapshotExtras owns that contract).
         */
        const extras: ProxmoxClusterSnapshotExtras =
          deriveProxmoxClusterSnapshotExtras(entries, snap);

        /*
         * A partial-by-design batch (PVE native push) is recounted from
         * the inventory it just wrote to, which spans every node's pushes.
         */
        if (snap?.countsFromInventory && entries.length > 0) {
          Object.assign(
            extras,
            proxmoxClusterCountsFromInventory(
              await ProxmoxResourceService.getInventorySummary({
                projectId: data.projectId,
                proxmoxClusterId: new ObjectID(liveIdStr),
              }),
            ),
          );
        }

        /*
         * THE CLUSTER WAS READ - the one place a Proxmox cluster turns
         * Connected (issue #7439). Extras come only from what the Proxmox
         * VE API says about the cluster: its nodes, guests, storage,
         * version, backup coverage or quorum, or a native push's recount.
         * A batch the agent sends while it cannot read the API - its own
         * scrape metrics, the per-node collectors of the nodes still up -
         * has none, and leaves lastSeenAt to age.
         */
        if (Object.keys(extras).length > 0) {
          await ProxmoxClusterService.updateLastSeen(
            new ObjectID(liveIdStr),
            extras,
          );
        }
      } catch (err) {
        logger.warn(
          `Proxmox snapshot writeback (cluster) failed for cluster ${clusterIdStr}: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }
  }

  /*
   * Drain the VMware buffers: inventory upsert + latest-metric mirror,
   * then the VMwareVCenter snapshot columns. The count columns are
   * computed from the SAME buffer the inventory rows were upserted
   * from — single-source rule, so the vCenter list counts and the
   * sidebar badges can never drift. Failures are logged and swallowed:
   * snapshots are best-effort and must never affect ClickHouse ingest.
   */
  private static async flushVMwareSnapshotBuffers(data: {
    projectId: ObjectID;
    resourceBuffer: Map<string, Map<string, VMwareResourceBufferEntry>>;
    vcenterBuffer: Map<string, VMwareVCenterSnapshotBufferEntry>;
    // Each VM's and resource pool's resource block (#11468).
    swapRateContexts?:
      | Map<string, Map<string, VMwareSwapRateRowContext>>
      | undefined;
  }): Promise<void> {
    const vcenterIdStrs: Set<string> = new Set<string>([
      ...data.resourceBuffer.keys(),
      ...data.vcenterBuffer.keys(),
    ]);

    for (const vcenterIdStr of vcenterIdStrs) {
      // The id this flush writes against: see writeForDiscoveredResource.
      let liveIdStr: string = vcenterIdStr;
      const byKey: Map<string, VMwareResourceBufferEntry> | undefined =
        data.resourceBuffer.get(vcenterIdStr);
      const entries: Array<VMwareResourceBufferEntry> = byKey
        ? Array.from(byKey.values())
        : [];
      const snap: VMwareVCenterSnapshotBufferEntry | undefined =
        data.vcenterBuffer.get(vcenterIdStr);

      if (entries.length > 0) {
        const getEntityKey: (e: VMwareResourceBufferEntry) => string = (
          e: VMwareResourceBufferEntry,
        ): string => {
          return `${vcenterIdStr}:${e.kind}:${e.externalId}`;
        };
        const getFingerprint: (e: VMwareResourceBufferEntry) => string = (
          e: VMwareResourceBufferEntry,
        ): string => {
          return IngestSnapshotThrottle.computeFingerprint([
            e.name,
            e.datacenterName,
            e.clusterName,
            e.hostName,
            e.resourcePoolName,
            e.resourcePoolPath,
            e.virtualAppName,
            e.vmInstanceUuid,
            e.isTemplate,
            computeVMwareIsPoweredOn(e),
          ]);
        };
        const selection: SnapshotThrottleSelection<VMwareResourceBufferEntry> =
          await IngestSnapshotThrottle.filterDueItems({
            namespace: "vmware-resource",
            items: entries,
            getEntityKey,
            getFingerprint,
          });
        if (selection.dueItems.length > 0) {
          /*
           * The inventory rows (names, place, power state, lastSeenAt) are
           * upserted once in a third of the stale-row threshold while
           * nothing in them changes, 5 minutes by default, and at once when
           * something does, such as a power state. A collection comes every
           * 2 minutes, and the row was upserted on every one (#12361). The
           * latest-metric mirror below still takes every collection: the
           * pages judge a part Reporting by its metricsUpdatedAt, and the
           * swap rates it works out feed alerts that look 5 minutes back.
           * A collection that upserts nothing writes against the id the
           * batch resolved; a replaced vCenter is found by the next upsert.
           */
          const inventory: SnapshotThrottleSelection<VMwareResourceBufferEntry> =
            await IngestSnapshotThrottle.filterDueItems({
              namespace: "vmware-resource-inventory",
              windowMs: IngestSnapshotThrottle.getWindowForStaleThresholdMs(
                VMwareResourceService.getStaleThresholdMinutes(),
              ),
              items: selection.dueItems,
              getEntityKey,
              getFingerprint,
            });
          try {
            if (inventory.dueItems.length > 0) {
              const resources: Array<ParsedVMwareResource> =
                inventory.dueItems.map((e: VMwareResourceBufferEntry) => {
                  return {
                    kind: e.kind,
                    externalId: e.externalId,
                    name: e.name,
                    datacenterName: e.datacenterName,
                    clusterName: e.clusterName,
                    hostName: e.hostName,
                    resourcePoolName: e.resourcePoolName,
                    resourcePoolPath: e.resourcePoolPath,
                    virtualAppName: e.virtualAppName,
                    vmInstanceUuid: e.vmInstanceUuid,
                    isTemplate: e.isTemplate,
                    isPoweredOn: computeVMwareIsPoweredOn(e),
                    lastSeenAt: e.observedAt,
                  };
                });
              liveIdStr = await this.writeForDiscoveredResource({
                kind: DiscoveredResourceKinds.VMwareVCenter,
                id: liveIdStr,
                write: async (vmwareVCenterId: ObjectID): Promise<void> => {
                  await VMwareResourceService.bulkUpsert({
                    projectId: data.projectId,
                    vmwareVCenterId,
                    resources,
                  });
                },
              });
            }

            const metrics: Array<VMwareResourceLatestMetric> =
              selection.dueItems.map((e: VMwareResourceBufferEntry) => {
                return deriveVMwareResourceLatestMetric(e);
              });
            const swapRates: Array<VMwareResourceSwapRateReading> =
              await VMwareResourceService.bulkUpdateLatestMetrics({
                projectId: data.projectId,
                vmwareVCenterId: new ObjectID(liveIdStr),
                metrics,
              });

            await this.writeVMwareSwapRateMetrics({
              projectId: data.projectId,
              vcenterIdStr: vcenterIdStr,
              readings: swapRates,
              contexts: data.swapRateContexts?.get(vcenterIdStr),
            });
            inventory.commit();
            selection.commit();
          } catch (err) {
            await inventory.release();
            await selection.release();
            logger.warn(
              `VMware snapshot writeback (inventory) failed for vCenter ${vcenterIdStr}: ${err instanceof Error ? err.message : String(err)}`,
            );
          }
        }
      }

      try {
        /*
         * Counts are only written when the batch carried at least one
         * resource of that kind — never zero a count on a partial batch
         * (deriveVMwareVCenterSnapshotExtras owns that contract).
         */
        const extras: VMwareVCenterSnapshotExtras =
          deriveVMwareVCenterSnapshotExtras(entries, snap);

        if (Object.keys(extras).length > 0) {
          await VMwareVCenterService.updateLastSeen(
            new ObjectID(liveIdStr),
            extras,
          );
        }
      } catch (err) {
        logger.warn(
          `VMware snapshot writeback (vCenter) failed for vCenter ${vcenterIdStr}: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }
  }

  /*
   * The swap rates the VMware flush just left on each VM's and resource
   * pool's row, as OneUptime's own metrics (#11468): one point per part
   * and direction at its report's time, under the part's own attributes and
   * resource, so the VM Memory Swapping alert template reads the same rate
   * the health view judges by, whichever collector the vCenter has. Past
   * the pipeline rules, as the synthetic host heartbeat is: OneUptime's
   * series, not what was sent. Best-effort, like the flush around it: the
   * job's own rows have landed already, so a failure is logged, never
   * retried by failing the job.
   */
  private static async writeVMwareSwapRateMetrics(data: {
    projectId: ObjectID;
    vcenterIdStr: string;
    readings: Array<VMwareResourceSwapRateReading>;
    contexts: Map<string, VMwareSwapRateRowContext> | undefined;
  }): Promise<void> {
    if (data.readings.length === 0 || !data.contexts) {
      return;
    }

    try {
      const rows: Array<JSONObject> = [];

      for (const point of VMwareSwapRateMetrics.getPoints({
        readings: data.readings,
        contexts: data.contexts,
      })) {
        rows.push(this.buildVMwareSwapRateRow(data.projectId, point));
      }

      if (rows.length === 0) {
        return;
      }

      const acks: Array<Promise<void>> = [];
      await this.submitMetricsBuffer(rows, acks, true);
      await Promise.all(acks);

      await VMwareSwapRateMetrics.registerCatalog(data.projectId);
    } catch (err) {
      logger.warn(
        `VMware swap rate metrics were not written for vCenter ${data.vcenterIdStr}: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
  }

  private static buildVMwareSwapRateRow(
    projectId: ObjectID,
    point: VMwareSwapRatePoint,
  ): JSONObject {
    return this.buildMetricRow({
      datapoint: point.datapoint,
      baseAttributes: point.context.baseAttributes,
      projectId: projectId,
      primaryEntityId: point.context.serviceMetadata.primaryEntityId!,
      serviceName: point.context.serviceMetadata.serviceName,
      metricName: point.metricName,
      metricPointType: MetricPointType.Gauge,
      serviceMetadata: point.context.serviceMetadata,
    });
  }

  /*
   * Drain the Ceph buffers: inventory upsert + latest-metric mirror,
   * then the CephCluster snapshot columns — computed from the SAME
   * buffer the inventory rows were upserted from (single-source rule).
   * Failures are logged and swallowed: snapshots are best-effort and
   * must never affect ClickHouse ingest.
   */
  private static async flushCephSnapshotBuffers(data: {
    projectId: ObjectID;
    resourceBuffer: Map<string, Map<string, CephResourceBufferEntry>>;
    clusterBuffer: Map<string, CephClusterSnapshotBufferEntry>;
  }): Promise<void> {
    const clusterIdStrs: Set<string> = new Set<string>([
      ...data.resourceBuffer.keys(),
      ...data.clusterBuffer.keys(),
    ]);

    for (const clusterIdStr of clusterIdStrs) {
      // The id this flush writes against: see writeForDiscoveredResource.
      let liveIdStr: string = clusterIdStr;
      const byKey: Map<string, CephResourceBufferEntry> | undefined =
        data.resourceBuffer.get(clusterIdStr);
      const entries: Array<CephResourceBufferEntry> = byKey
        ? Array.from(byKey.values())
        : [];

      if (entries.length > 0) {
        const selection: SnapshotThrottleSelection<CephResourceBufferEntry> =
          await IngestSnapshotThrottle.filterDueItems({
            namespace: "ceph-resource",
            items: entries,
            getEntityKey: (e: CephResourceBufferEntry): string => {
              return `${clusterIdStr}:${e.kind}:${e.externalId}`;
            },
            getFingerprint: (e: CephResourceBufferEntry): string => {
              return IngestSnapshotThrottle.computeFingerprint([
                e.name,
                e.hostname,
                e.daemonVersion,
                e.deviceClass,
                e.isUp,
                e.isIn,
                e.inQuorum,
              ]);
            },
          });
        if (selection.dueItems.length > 0) {
          try {
            const resources: Array<ParsedCephResource> = selection.dueItems.map(
              (e: CephResourceBufferEntry) => {
                return {
                  kind: e.kind,
                  externalId: e.externalId,
                  name: e.name,
                  hostname: e.hostname,
                  daemonVersion: e.daemonVersion,
                  deviceClass: e.deviceClass,
                  isUp: e.isUp,
                  isIn: e.isIn,
                  inQuorum: e.inQuorum,
                  lastSeenAt: e.observedAt,
                };
              },
            );
            liveIdStr = await this.writeForDiscoveredResource({
              kind: DiscoveredResourceKinds.CephCluster,
              id: liveIdStr,
              write: async (cephClusterId: ObjectID): Promise<void> => {
                await CephResourceService.bulkUpsert({
                  projectId: data.projectId,
                  cephClusterId,
                  resources,
                });
              },
            });

            const metrics: Array<CephResourceLatestMetric> =
              selection.dueItems.map((e: CephResourceBufferEntry) => {
                return {
                  kind: e.kind,
                  externalId: e.externalId,
                  statBytes: e.statBytes,
                  statBytesUsed: e.statBytesUsed,
                  applyLatencyMs: e.applyLatencyMs,
                  commitLatencyMs: e.commitLatencyMs,
                  pgCount: e.pgCount,
                  storedBytes: e.storedBytes,
                  maxAvailBytes: e.maxAvailBytes,
                  objects: e.objects,
                  readOpsCounter: e.readOpsCounter,
                  writeOpsCounter: e.writeOpsCounter,
                  observedAt: e.observedAt,
                };
              });
            await CephResourceService.bulkUpdateLatestMetrics({
              projectId: data.projectId,
              cephClusterId: new ObjectID(liveIdStr),
              metrics,
            });
            selection.commit();
          } catch (err) {
            await selection.release();
            logger.warn(
              `Ceph snapshot writeback (inventory) failed for cluster ${clusterIdStr}: ${err instanceof Error ? err.message : String(err)}`,
            );
          }
        }
      }

      try {
        const snap: CephClusterSnapshotBufferEntry | undefined =
          data.clusterBuffer.get(clusterIdStr);
        /*
         * Counts are only written when the batch carried the matching
         * identity series — never zero a count on a partial batch
         * (deriveCephClusterSnapshotExtras owns that contract).
         */
        const extras: CephClusterSnapshotExtras =
          deriveCephClusterSnapshotExtras(entries, snap);

        if (Object.keys(extras).length > 0) {
          await CephClusterService.updateLastSeen(
            new ObjectID(liveIdStr),
            extras,
          );
        }
      } catch (err) {
        logger.warn(
          `Ceph snapshot writeback (cluster) failed for cluster ${clusterIdStr}: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }
  }

  /*
   * Drain the storage array buffers: inventory upsert, then the StorageArray
   * snapshot columns — computed from the SAME buffer the inventory rows were
   * upserted from (single-source rule). Failures are logged and swallowed:
   * snapshots are best-effort and must never affect ClickHouse ingest.
   *
   * declaredSystems holds each array's declared `storage.system`; an array
   * that sent no series any platform's extractor read is visited for it
   * too, so an array of a platform OneUptime has no extractor for is still
   * labelled (resolveStorageArraySystem decides when the declaration
   * counts).
   */
  private static async flushStorageArraySnapshotBuffers(data: {
    projectId: ObjectID;
    resourceBuffer: Map<string, Map<string, StorageArrayResourceBufferEntry>>;
    arrayBuffer: Map<string, StorageArraySnapshotBufferEntry>;
    declaredSystems: Map<string, string>;
  }): Promise<void> {
    const arrayIdStrs: Set<string> = new Set<string>([
      ...data.resourceBuffer.keys(),
      ...data.arrayBuffer.keys(),
      ...data.declaredSystems.keys(),
    ]);

    for (const arrayIdStr of arrayIdStrs) {
      // The id this flush writes against: see writeForDiscoveredResource.
      let liveIdStr: string = arrayIdStr;
      const byKey: Map<string, StorageArrayResourceBufferEntry> | undefined =
        data.resourceBuffer.get(arrayIdStr);
      const snap: StorageArraySnapshotBufferEntry | undefined =
        data.arrayBuffer.get(arrayIdStr);
      const entries: Array<StorageArrayResourceBufferEntry> =
        getStorageArrayResourceRows(
          byKey ? Array.from(byKey.values()) : [],
          snap,
        );

      if (entries.length > 0) {
        const selection: SnapshotThrottleSelection<StorageArrayResourceBufferEntry> =
          await IngestSnapshotThrottle.filterDueItems({
            namespace: "storage-array-resource",
            items: entries,
            getEntityKey: (e: StorageArrayResourceBufferEntry): string => {
              return `${arrayIdStr}:${e.kind}:${e.externalId}`;
            },
            getFingerprint: (e: StorageArrayResourceBufferEntry): string => {
              return IngestSnapshotThrottle.computeFingerprint([
                e.name,
                e.status,
                e.statusDetail,
                e.componentType,
                e.model,
                e.firmwareVersion,
                e.groupName,
                e.connectionCount,
              ]);
            },
          });
        if (selection.dueItems.length > 0) {
          try {
            const resources: Array<ParsedStorageArrayResource> =
              selection.dueItems.map((e: StorageArrayResourceBufferEntry) => {
                return {
                  kind: e.kind,
                  externalId: e.externalId,
                  name: e.name,
                  status: e.status,
                  statusDetail: e.statusDetail,
                  componentType: e.componentType,
                  model: e.model,
                  firmwareVersion: e.firmwareVersion,
                  groupName: e.groupName,
                  capacityBytes: e.capacityBytes,
                  usedBytes: e.usedBytes,
                  dataReductionRatio: e.dataReductionRatio,
                  readLatencyUsec: e.readLatencyUsec,
                  writeLatencyUsec: e.writeLatencyUsec,
                  readIops: e.readIops,
                  writeIops: e.writeIops,
                  readBytesPerSec: e.readBytesPerSec,
                  writeBytesPerSec: e.writeBytesPerSec,
                  temperatureCelsius: e.temperatureCelsius,
                  replicationLagMs: e.replicationLagMs,
                  connectionCount: e.connectionCount,
                  details: e.details,
                  lastSeenAt: e.observedAt,
                };
              });
            liveIdStr = await this.writeForDiscoveredResource({
              kind: DiscoveredResourceKinds.StorageArray,
              id: liveIdStr,
              write: async (storageArrayId: ObjectID): Promise<void> => {
                await StorageArrayResourceService.bulkUpsert({
                  projectId: data.projectId,
                  storageArrayId,
                  resources,
                });
              },
            });
            selection.commit();
          } catch (err) {
            await selection.release();
            logger.warn(
              `Storage array snapshot writeback (inventory) failed for storage array ${arrayIdStr}: ${err instanceof Error ? err.message : String(err)}`,
            );
          }
        }
      }

      /*
       * A volume detached from its last host drops out of the hosts'
       * connections, so the upsert above never writes its count again. A batch that knows every connection zeroes the rest —
       * after the upsert, outside it: an array whose last host was deleted
       * has no row to upsert and still has counts to clear.
       */
      const volumeConnectionCounts: Record<string, number> | null =
        getVolumeConnectionCounts(entries, snap);
      if (volumeConnectionCounts) {
        const volConnFingerprint: string =
          IngestSnapshotThrottle.computeFingerprint([volumeConnectionCounts]);
        const shouldWriteVolConn: boolean =
          await IngestSnapshotThrottle.shouldWrite({
            namespace: "storage-array-vol-conn",
            entityKey: arrayIdStr,
            fingerprint: volConnFingerprint,
          });
        if (shouldWriteVolConn) {
          try {
            /*
             * The named volumes' counts get their own UPDATE too: the
             * connection-only rows above ride the upsert's lastSeenAt guard,
             * which drops them when the volumes scrape was flushed first.
             */
            await StorageArrayResourceService.setVolumeConnectionCounts({
              storageArrayId: new ObjectID(liveIdStr),
              connectionCounts: volumeConnectionCounts,
            });
            await StorageArrayResourceService.resetVolumeConnectionCounts({
              storageArrayId: new ObjectID(liveIdStr),
              connectedVolumeNames: Object.keys(volumeConnectionCounts),
            });
            IngestSnapshotThrottle.markWritten({
              namespace: "storage-array-vol-conn",
              entityKey: arrayIdStr,
              fingerprint: volConnFingerprint,
            });
          } catch (err) {
            await IngestSnapshotThrottle.release({
              namespace: "storage-array-vol-conn",
              entityKey: arrayIdStr,
            });
            logger.warn(
              `Storage array snapshot writeback (volume connections) failed for storage array ${arrayIdStr}: ${err instanceof Error ? err.message : String(err)}`,
            );
          }
        }
      }

      try {
        /*
         * Counts are only written when the batch carried the matching
         * series — never zero a count on a partial batch
         * (deriveStorageArraySnapshotExtras owns that contract).
         */
        const extras: StorageArraySnapshotDerivedExtras =
          deriveStorageArraySnapshotExtras(entries, snap);

        const storageSystem: string | undefined = resolveStorageArraySystem({
          derived: extras.storageSystem,
          declared: data.declaredSystems.get(arrayIdStr),
        });
        if (storageSystem) {
          extras.storageSystem = storageSystem;
        }

        if (Object.keys(extras).length > 0) {
          await StorageArrayService.updateLastSeen(
            new ObjectID(liveIdStr),
            extras,
          );
        }
      } catch (err) {
        logger.warn(
          `Storage array snapshot writeback (array) failed for storage array ${arrayIdStr}: ${err instanceof Error ? err.message : String(err)}`,
        );
      }

      /*
       * The count of each kind whose complete list the batch carried
       * (StorageArray.countsByKind), merged into what the row holds: a
       * volumes batch never erases the hosts count, and a kind whose last
       * object was deleted is written 0.
       */
      try {
        const countsByKind: Record<string, number> | null =
          deriveStorageArrayCountsByKind(entries, snap);
        if (countsByKind) {
          const countsFingerprint: string =
            IngestSnapshotThrottle.computeFingerprint([countsByKind]);
          const shouldWriteCounts: boolean =
            await IngestSnapshotThrottle.shouldWrite({
              namespace: "storage-array-counts",
              entityKey: arrayIdStr,
              fingerprint: countsFingerprint,
            });
          if (shouldWriteCounts) {
            try {
              await StorageArrayService.mergeCountsByKind({
                storageArrayId: new ObjectID(liveIdStr),
                countsByKind: countsByKind,
              });
              IngestSnapshotThrottle.markWritten({
                namespace: "storage-array-counts",
                entityKey: arrayIdStr,
                fingerprint: countsFingerprint,
              });
            } catch (writeErr) {
              await IngestSnapshotThrottle.release({
                namespace: "storage-array-counts",
                entityKey: arrayIdStr,
              });
              throw writeErr;
            }
          }
        }
      } catch (err) {
        logger.warn(
          `Storage array snapshot writeback (counts by kind) failed for storage array ${arrayIdStr}: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }
  }

  /*
   * Drain the XCP-ng buffers, per pool: the inventory upsert (hosts, VMs,
   * storage repositories, virtual disks), then - for a pool this batch read
   * - its counts recounted from the stored inventory and its heartbeat
   * (XcpNgPoolService.updateLastSeen), then what Xen Orchestra called the
   * pool and itself. Failures are logged and swallowed: the inventory is
   * best-effort and must never affect ClickHouse ingest.
   */
  private static async flushXcpNgSnapshotBuffers(data: {
    projectId: ObjectID;
    resourceBuffer: Map<string, XcpNgPoolResourceBuffer>;
    poolBuffer: Map<string, XcpNgPoolSnapshotBufferEntry>;
    reportedNames: Map<
      string,
      { reportedName: string | null; xenOrchestraName: string | null }
    >;
  }): Promise<void> {
    const poolIdStrs: Set<string> = new Set<string>([
      ...data.resourceBuffer.keys(),
      ...data.poolBuffer.keys(),
      ...data.reportedNames.keys(),
    ]);

    for (const poolIdStr of poolIdStrs) {
      // The id this flush writes against: see writeForDiscoveredResource.
      let liveIdStr: string = poolIdStr;
      const rows: Array<ParsedXcpNgResource> = getXcpNgResourceRows(
        data.resourceBuffer.get(poolIdStr),
      );

      if (rows.length > 0) {
        const selection: SnapshotThrottleSelection<ParsedXcpNgResource> =
          await IngestSnapshotThrottle.filterDueItems({
            namespace: "xcpng-resource",
            items: rows,
            getEntityKey: (r: ParsedXcpNgResource): string => {
              return `${poolIdStr}:${r.kind}:${r.externalId}`;
            },
            getFingerprint: (r: ParsedXcpNgResource): string => {
              return IngestSnapshotThrottle.computeFingerprint([
                r.name,
                r.powerState,
                r.isUp,
                r.isEnabled,
                r.isControlDomain,
                r.parentHostExternalId,
                r.parentHostName,
                r.storageRepositoryExternalId,
                r.vmExternalId,
              ]);
            },
          });
        if (selection.dueItems.length > 0) {
          try {
            liveIdStr = await this.writeForDiscoveredResource({
              kind: DiscoveredResourceKinds.XcpNgPool,
              id: liveIdStr,
              write: async (xcpNgPoolId: ObjectID): Promise<void> => {
                await XcpNgResourceService.bulkUpsert({
                  projectId: data.projectId,
                  xcpNgPoolId,
                  resources: selection.dueItems,
                });
              },
            });
            selection.commit();
          } catch (err) {
            await selection.release();
            logger.warn(
              `XCP-ng snapshot writeback (inventory) failed for XCP-ng pool ${poolIdStr}: ${err instanceof Error ? err.message : String(err)}`,
            );
          }
        }
      }

      const snap: XcpNgPoolSnapshotBufferEntry | undefined =
        data.poolBuffer.get(poolIdStr);
      if (!snap || !snap.wasRead) {
        // Only staleness markers, or nothing Xen Orchestra reports: not a read.
        continue;
      }

      const summaryFingerprint: string =
        IngestSnapshotThrottle.computeFingerprint([rows.length]);
      const shouldWriteSummary: boolean =
        await IngestSnapshotThrottle.shouldWrite({
          namespace: "xcpng-pool-summary",
          entityKey: poolIdStr,
          fingerprint: summaryFingerprint,
        });
      if (shouldWriteSummary) {
        try {
          const summary: XcpNgInventorySummary =
            await XcpNgResourceService.getInventorySummary({
              projectId: data.projectId,
              xcpNgPoolId: new ObjectID(liveIdStr),
            });
          await XcpNgPoolService.updateLastSeen(
            new ObjectID(liveIdStr),
            summary,
          );
          IngestSnapshotThrottle.markWritten({
            namespace: "xcpng-pool-summary",
            entityKey: poolIdStr,
            fingerprint: summaryFingerprint,
          });
        } catch (err) {
          await IngestSnapshotThrottle.release({
            namespace: "xcpng-pool-summary",
            entityKey: poolIdStr,
          });
          logger.warn(
            `XCP-ng snapshot writeback (pool) failed for XCP-ng pool ${poolIdStr}: ${err instanceof Error ? err.message : String(err)}`,
          );
        }
      }

      const names:
        | { reportedName: string | null; xenOrchestraName: string | null }
        | undefined = data.reportedNames.get(poolIdStr);
      if (names) {
        const namesFingerprint: string =
          IngestSnapshotThrottle.computeFingerprint([
            names.reportedName,
            names.xenOrchestraName,
          ]);
        const shouldWriteNames: boolean =
          await IngestSnapshotThrottle.shouldWrite({
            namespace: "xcpng-pool-names",
            entityKey: poolIdStr,
            fingerprint: namesFingerprint,
          });
        if (shouldWriteNames) {
          try {
            await XcpNgPoolService.recordReportedNames({
              xcpNgPoolId: new ObjectID(liveIdStr),
              reportedName: names.reportedName || undefined,
              xenOrchestraName: names.xenOrchestraName || undefined,
            });
            IngestSnapshotThrottle.markWritten({
              namespace: "xcpng-pool-names",
              entityKey: poolIdStr,
              fingerprint: namesFingerprint,
            });
          } catch (err) {
            await IngestSnapshotThrottle.release({
              namespace: "xcpng-pool-names",
              entityKey: poolIdStr,
            });
            logger.warn(
              `XCP-ng snapshot writeback (names) failed for XCP-ng pool ${poolIdStr}: ${err instanceof Error ? err.message : String(err)}`,
            );
          }
        }
      }
    }
  }

  /*
   * Drain the IoT buffers: device inventory upsert + latest-metric
   * mirror, then the IoTFleet snapshot columns. The count columns are
   * computed from the SAME buffer the inventory rows were upserted from
   * — single-source rule, so list-page counts and sidebar badges can
   * never drift. Failures are logged and swallowed: snapshots are
   * best-effort and must never affect ClickHouse ingest.
   */
  /*
   * One resource of a database's engine telemetry, read for the queries its
   * alert templates read (DatabaseEngineReadingsScan) and added to the
   * database's readings for this batch - per reporting agent, so the
   * members of a replica set that share one DATABASE_SERVER_ID each keep
   * their own. A resource that carries none of those metrics adds nothing.
   */
  private static bufferDatabaseEngineReadings(data: {
    buffer: DatabaseEngineReadingsBuffer;
    databaseServerId: ObjectID;
    resourceAttributes: JSONArray;
    scopeMetrics: JSONArray;
  }): void {
    const databaseServerId: string = data.databaseServerId.toString();
    const instance: string = getDatabaseEngineReadingsInstanceFromAttributes(
      data.resourceAttributes,
    );
    const byInstance: Map<string, DatabaseEngineReadingAccumulators> =
      data.buffer.get(databaseServerId) ||
      new Map<string, DatabaseEngineReadingAccumulators>();
    const accumulators: DatabaseEngineReadingAccumulators =
      byInstance.get(instance) || new Map();

    const read: number = accumulateDatabaseEngineReadings({
      accumulators: accumulators,
      scopeMetrics: data.scopeMetrics,
    });

    if (read === 0) {
      return;
    }

    byInstance.set(instance, accumulators);
    data.buffer.set(databaseServerId, byInstance);
  }

  /*
   * Each database's readings of this batch, stored on the database
   * (DatabaseServerService.recordEngineReadings: at most once a minute per
   * database and agent, judged by its engine's alert template lines on the
   * way). Best-effort like the snapshot buffers: readings describe a batch
   * whose rows already landed, and must never fail it.
   */
  private static async flushDatabaseEngineReadings(data: {
    buffer: DatabaseEngineReadingsBuffer;
  }): Promise<void> {
    for (const [databaseServerId, byInstance] of data.buffer) {
      for (const [instance, accumulators] of byInstance) {
        const values: Record<string, number> =
          finishDatabaseEngineReadings(accumulators);

        const metricKeys: Array<string> = Object.keys(values).sort();
        if (metricKeys.length === 0) {
          continue;
        }

        const entityKey: string = `${databaseServerId}:${instance}`;
        const fingerprint: string = IngestSnapshotThrottle.computeFingerprint([
          metricKeys,
        ]);
        const shouldWrite: boolean = await IngestSnapshotThrottle.shouldWrite({
          namespace: "db-engine-readings",
          entityKey,
          fingerprint,
        });
        if (!shouldWrite) {
          continue;
        }

        try {
          await DatabaseServerService.recordEngineReadings({
            databaseServerId: new ObjectID(databaseServerId),
            instance: instance,
            values: values,
          });
          IngestSnapshotThrottle.markWritten({
            namespace: "db-engine-readings",
            entityKey,
            fingerprint,
          });
        } catch (error) {
          await IngestSnapshotThrottle.release({
            namespace: "db-engine-readings",
            entityKey,
          });
          logger.warn(
            `Database engine readings for ${databaseServerId} failed (best-effort): ${
              error instanceof Error ? error.message : String(error)
            }`,
          );
        }
      }
    }
  }

  private static async flushIoTSnapshotBuffers(data: {
    projectId: ObjectID;
    resourceBuffer: Map<string, Map<string, IoTDeviceBufferEntry>>;
    fleetBuffer: Map<string, IoTFleetSnapshotBufferEntry>;
  }): Promise<void> {
    const fleetIdStrs: Set<string> = new Set<string>([
      ...data.resourceBuffer.keys(),
      ...data.fleetBuffer.keys(),
    ]);

    for (const fleetIdStr of fleetIdStrs) {
      // The id this flush writes against: see writeForDiscoveredResource.
      let liveIdStr: string = fleetIdStr;
      const byKey: Map<string, IoTDeviceBufferEntry> | undefined =
        data.resourceBuffer.get(fleetIdStr);
      const entries: Array<IoTDeviceBufferEntry> = byKey
        ? Array.from(byKey.values())
        : [];
      const snap: IoTFleetSnapshotBufferEntry | undefined =
        data.fleetBuffer.get(fleetIdStr);

      if (entries.length > 0) {
        const selection: SnapshotThrottleSelection<IoTDeviceBufferEntry> =
          await IngestSnapshotThrottle.filterDueItems({
            namespace: "iot-device",
            items: entries,
            getEntityKey: (e: IoTDeviceBufferEntry): string => {
              return `${fleetIdStr}:${e.kind}:${e.externalId}`;
            },
            getFingerprint: (e: IoTDeviceBufferEntry): string => {
              return IngestSnapshotThrottle.computeFingerprint([
                e.name,
                e.deviceType,
                e.firmwareVersion,
                e.isUp,
              ]);
            },
          });
        if (selection.dueItems.length > 0) {
          try {
            const devices: Array<ParsedIoTDevice> = selection.dueItems.map(
              (e: IoTDeviceBufferEntry) => {
                return {
                  kind: e.kind,
                  externalId: e.externalId,
                  name: e.name,
                  deviceType: e.deviceType,
                  firmwareVersion: e.firmwareVersion,
                  isUp: e.isUp,
                  uptimeSeconds: e.uptimeSeconds,
                  lastSeenAt: e.observedAt,
                };
              },
            );
            liveIdStr = await this.writeForDiscoveredResource({
              kind: DiscoveredResourceKinds.IoTFleet,
              id: liveIdStr,
              write: async (iotFleetId: ObjectID): Promise<void> => {
                await IoTDeviceService.bulkUpsert({
                  projectId: data.projectId,
                  iotFleetId,
                  devices,
                });
              },
            });

            const metrics: Array<IoTDeviceLatestMetric> =
              selection.dueItems.map((e: IoTDeviceBufferEntry) => {
                return {
                  kind: e.kind,
                  externalId: e.externalId,
                  cpuPercent: e.latestCpuPercent,
                  memoryBytes: e.latestMemoryBytes,
                  maxMemoryBytes: e.maxMemoryBytes,
                  memoryPercent:
                    e.latestMemoryBytes !== null &&
                    e.maxMemoryBytes !== null &&
                    e.maxMemoryBytes > 0
                      ? (e.latestMemoryBytes / e.maxMemoryBytes) * 100
                      : null,
                  batteryPercent: e.latestBatteryPercent,
                  signalStrengthDbm: e.latestSignalStrengthDbm,
                  temperatureCelsius: e.latestTemperatureCelsius,
                  observedAt: e.observedAt,
                };
              });
            await IoTDeviceService.bulkUpdateLatestMetrics({
              projectId: data.projectId,
              iotFleetId: new ObjectID(liveIdStr),
              metrics,
            });
            selection.commit();
          } catch (err) {
            await selection.release();
            logger.warn(
              `IoT snapshot writeback (inventory) failed for fleet ${fleetIdStr}: ${err instanceof Error ? err.message : String(err)}`,
            );
          }
        }
      }

      try {
        /*
         * Counts are only written when the batch carried the matching
         * identity series — never zero a count on a partial batch
         * (deriveIoTFleetSnapshotExtras owns that contract).
         */
        const extras: IoTFleetSnapshotExtras = deriveIoTFleetSnapshotExtras(
          entries,
          snap,
        );

        if (Object.keys(extras).length > 0) {
          await IoTFleetService.updateLastSeen(new ObjectID(liveIdStr), extras);
        }
      } catch (err) {
        logger.warn(
          `IoT snapshot writeback (fleet) failed for fleet ${fleetIdStr}: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }
  }

  /*
   * The pipeline-rule-visible slice of a metric row: `name`, `attributes`,
   * `attributeKeys` — the only fields MetricPipelineRuleService reads or
   * writes. Built per datapoint BEFORE the rules run; completeMetricRow
   * below assembles the rest of the row only for datapoints the rules kept,
   * so a dropped datapoint never pays for timestamp parsing, bucket/quantile
   * decoding, exemplar extraction, _id generation or retention resolution.
   */
  private static buildMetricEvaluationRow(data: {
    datapoint: JSONObject;
    baseAttributes: Dictionary<AttributeType | Array<AttributeType>>;
    /*
     * The base map's keys, pre-sorted once per metric by the caller.
     * When present, per-datapoint attributeKeys is a linear sorted-merge
     * instead of a full O(N log N) re-sort — with provably identical
     * output (see TelemetryUtil.mergeAttributeKeysWithSortedBase). When
     * absent (heartbeat path), the historical full sort runs.
     */
    sortedBaseAttributeKeys?: Array<string> | undefined;
    metricName: string;
  }): JSONObject {
    /*
     * Each datapoint gets its OWN attribute map — pipeline rules mutate
     * attributes in place, so sharing the base map (or any row's map)
     * across datapoints would let one row's transform corrupt its
     * siblings. One copy per row is the floor: mergeOwnValues, which keeps
     * an attribute named __proto__ as a key and copies by spread - a
     * twentieth of the key-by-key Object.assign it replaces (#6086).
     */
    let attributes: Dictionary<AttributeType | Array<AttributeType>>;
    let attributeKeys: Array<string>;

    if (data.datapoint["attributes"]) {
      const datapointAttributes: Dictionary<
        AttributeType | Array<AttributeType>
      > = TelemetryUtil.getAttributes({
        items: (data.datapoint["attributes"] as JSONArray) || [],
        prefixKeysWithString: "",
      });

      attributes = mergeOwnValues<AttributeType | Array<AttributeType>>(
        data.baseAttributes,
        datapointAttributes,
      );

      attributeKeys = data.sortedBaseAttributeKeys
        ? TelemetryUtil.mergeAttributeKeysWithSortedBase({
            sortedBaseAttributeKeys: data.sortedBaseAttributeKeys,
            additionalAttributeKeys: Object.keys(datapointAttributes),
          })
        : TelemetryUtil.getAttributeKeys(attributes);
    } else {
      attributes = mergeOwnValues<AttributeType | Array<AttributeType>>(
        data.baseAttributes,
      );

      attributeKeys = data.sortedBaseAttributeKeys
        ? data.sortedBaseAttributeKeys.slice()
        : TelemetryUtil.getAttributeKeys(attributes);
    }

    return {
      name: data.metricName,
      attributes: attributes,
      attributeKeys: attributeKeys,
    };
  }

  /*
   * Assemble the full metric row for a datapoint that survived the pipeline
   * rules. `evaluationRow` is the (possibly transformed) output of
   * buildMetricEvaluationRow / applyRules; its name / attributes /
   * attributeKeys land in the exact field positions the pre-split builder
   * used, so kept rows keep byte-identical shape and key order.
   */
  private static completeMetricRow(data: {
    evaluationRow: JSONObject;
    datapoint: JSONObject;
    projectId: ObjectID;
    primaryEntityId: ObjectID;
    metricPointType: MetricPointType;
    aggregationTemporality?: OtelAggregationTemporality | undefined;
    isMonotonic?: boolean;
    serviceMetadata: TelemetryServiceMetadata;
  }): JSONObject {
    const ingestionStamp: IngestionStamp = getIngestionStamp();

    const timeFields: MetricTimestamp = this.safeParseUnixNano(
      data.datapoint["timeUnixNano"] as string | number | undefined,
      "metric datapoint timeUnixNano",
    );

    const startTimeRaw: string | number | undefined = data.datapoint[
      "startTimeUnixNano"
    ] as string | number | undefined;

    const startTimeFields: MetricTimestamp | null = startTimeRaw
      ? this.safeParseUnixNano(
          startTimeRaw,
          "metric datapoint startTimeUnixNano",
        )
      : null;

    const valueFromInt: number | null = this.toNumberOrNull(
      data.datapoint["asInt"],
    );
    const valueFromDouble: number | null = this.toNumberOrNull(
      data.datapoint["asDouble"],
    );
    /*
     * A plain (non-`optional`) proto3 scalar has no presence: the Collector,
     * like every canonical encoder, leaves a 0 off the wire in protobuf and
     * in OTLP/JSON alike, so the decoded key is simply absent - and the
     * proto3 JSON mapping reads a `null` field as that same default. For
     * such a field, absent or null IS 0. A value that is present but not a
     * finite number (NaN, +/-Inf, a non-numeric string) is unknown: null.
     */
    const readProto3Number: (raw: unknown) => number | null = (
      raw: unknown,
    ): number | null => {
      return raw === undefined || raw === null ? 0 : this.toNumberOrNull(raw);
    };

    /*
     * `count` is a plain `fixed64` on Histogram, ExponentialHistogram and
     * Summary points, and a Summary's `sum` a plain `double`. Read with
     * toNumberOrNull, an idle point (nothing observed: an empty delta
     * histogram interval, a Prometheus summary with no observations yet)
     * was stored with count null, and a Summary with sum null - and so
     * value null, since its row value is its sum. MetricService only treats
     * a row with a count and a sum as a distribution row, so a Summary whose
     * observations were all 0 (count written, sum elided) lost them from
     * Count and Avg (GH#3978). Histogram / ExponentialHistogram `sum`, `min`
     * and `max` are `optional` (explicit presence): absent there means "not
     * recorded", and null is right. Gauge and Sum points carry no count or
     * sum at all.
     */
    const hasPlainCount: boolean =
      data.metricPointType === MetricPointType.Histogram ||
      data.metricPointType === MetricPointType.ExponentialHistogram ||
      data.metricPointType === MetricPointType.Summary;
    const count: number | null = hasPlainCount
      ? readProto3Number(data.datapoint["count"])
      : this.toNumberOrNull(data.datapoint["count"]);
    const sum: number | null =
      data.metricPointType === MetricPointType.Summary
        ? readProto3Number(data.datapoint["sum"])
        : this.toNumberOrNull(data.datapoint["sum"]);
    const min: number | null = this.toNumberOrNull(data.datapoint["min"]);
    const max: number | null = this.toNumberOrNull(data.datapoint["max"]);

    const bucketCounts: Array<number> = Array.isArray(
      data.datapoint["bucketCounts"],
    )
      ? (data.datapoint["bucketCounts"] as Array<number | string>).map(
          (entry: number | string) => {
            const parsed: number | null = this.toNumberOrNull(entry);
            return parsed === null ? 0 : parsed;
          },
        )
      : [];

    const explicitBoundsRaw: Array<number | string> | undefined = Array.isArray(
      data.datapoint["explicitBounds"],
    )
      ? (data.datapoint["explicitBounds"] as Array<number | string>)
      : undefined;

    const explicitBounds: Array<number> = explicitBoundsRaw
      ? explicitBoundsRaw
          .map((entry: number | string) => {
            return this.toNumberOrNull(entry);
          })
          .filter((entry: number | null): entry is number => {
            return entry !== null;
          })
      : [];

    /*
     * ExponentialHistogram-specific fields. The proto carries `scale`,
     * `zeroCount`, and two `Buckets { offset, bucket_counts[] }` substructs
     * (positive/negative). For non-exponential metric types these are all
     * absent on the datapoint and we default to 0 / [] (matches the column
     * defaults in the model).
     */
    const scale: number | null = this.toNumberOrNull(data.datapoint["scale"]);
    const zeroCount: number | null = this.toNumberOrNull(
      data.datapoint["zeroCount"],
    );

    const parseBucketsField: (raw: unknown) => {
      offset: number;
      bucketCounts: Array<number>;
    } = (raw: unknown): { offset: number; bucketCounts: Array<number> } => {
      const obj: JSONObject = (raw as JSONObject) || {};
      const offsetParsed: number | null = this.toNumberOrNull(obj["offset"]);
      const bucketCountsRaw: Array<number | string> = Array.isArray(
        obj["bucketCounts"],
      )
        ? (obj["bucketCounts"] as Array<number | string>)
        : [];
      return {
        offset: offsetParsed === null ? 0 : offsetParsed,
        bucketCounts: bucketCountsRaw.map((entry: number | string) => {
          const parsed: number | null = this.toNumberOrNull(entry);
          return parsed === null ? 0 : parsed;
        }),
      };
    };

    const positiveBuckets: {
      offset: number;
      bucketCounts: Array<number>;
    } = parseBucketsField(data.datapoint["positive"]);
    const negativeBuckets: {
      offset: number;
      bucketCounts: Array<number>;
    } = parseBucketsField(data.datapoint["negative"]);

    /*
     * Summary-specific fields. The proto carries
     * `quantile_values: repeated { quantile: double, value: double }`.
     * We split into two parallel Float64 arrays keyed by index, matching the
     * bucketCounts/explicitBounds convention used by histograms.
     *
     * Both are plain proto3 doubles, so they go through readProto3Number: an
     * absent (or JSON null) field IS 0. Skipping such an entry dropped
     * quantile 0, and any quantile whose value was 0, from every exporter
     * that elides zeros (found by the GH#3978 wire-format tests). A field
     * that is present but not a finite number, or an entry that is not an
     * object, still drops the whole entry so the two arrays stay
     * length-aligned.
     */
    const quantileEntriesRaw: JSONArray = Array.isArray(
      data.datapoint["quantileValues"],
    )
      ? (data.datapoint["quantileValues"] as JSONArray)
      : [];
    const summaryQuantiles: Array<number> = [];
    const summaryValues: Array<number> = [];
    for (const entryUnknown of quantileEntriesRaw) {
      if (!entryUnknown || typeof entryUnknown !== "object") {
        continue;
      }
      const entry: JSONObject = entryUnknown as JSONObject;
      const q: number | null = readProto3Number(entry["quantile"]);
      const v: number | null = readProto3Number(entry["value"]);
      if (q === null || v === null) {
        continue;
      }
      summaryQuantiles.push(q);
      summaryValues.push(v);
    }

    /*
     * A stale marker (OTLP NO_RECORDED_VALUE, #11647): its series ended. It
     * holds no reading, so it is stored with no value and no count, whatever
     * its point type - the row every read leaves out, and PromQL ends the
     * series at (MetricRecordedValue). The Prometheus receiver sends a
     * histogram's and a summary's marker with their plain count and sum left
     * off the wire and their bucket counts zeroed, which read above as a
     * point of 0 observations: a counter reset to PromQL, and a bucket of
     * real zeros to every other read. Its bounds and quantiles are kept, to
     * name the series it ends.
     */
    const isStaleMarker: boolean = isNoRecordedValueDataPoint(data.datapoint);

    if (isStaleMarker) {
      for (const entryUnknown of quantileEntriesRaw) {
        const quantile: number | null =
          entryUnknown && typeof entryUnknown === "object"
            ? readProto3Number((entryUnknown as JSONObject)["quantile"])
            : null;

        if (quantile !== null && !summaryQuantiles.includes(quantile)) {
          summaryQuantiles.push(quantile);
        }
      }
    }

    // Extract exemplar trace/span IDs from the first exemplar that has a traceId
    const exemplarTraceAndSpanIds: {
      traceId: string | null;
      spanId: string | null;
    } = this.extractExemplarIds(data.datapoint["exemplars"] as JSONArray);

    const retentionDays: number = resolveTelemetryRetentionInDays({
      pillar: "metrics",
      serviceConfig: data.serviceMetadata.serviceRetentionConfig,
      serviceRetentionInDays: data.serviceMetadata.serviceRetentionInDays,
      projectConfig: data.serviceMetadata.projectRetentionConfig,
      projectRetentionInDays: data.serviceMetadata.projectRetentionInDays,
    });

    const row: JSONObject = {
      _id: ObjectID.generateTimeOrdered().toString(),
      createdAt: ingestionStamp.db,
      projectId: data.projectId.toString(),
      primaryEntityId: data.primaryEntityId.toString(),
      primaryEntityType: data.serviceMetadata.primaryEntityType,
      entityKeys: data.serviceMetadata.entityKeys || [],
      ...getScalarEntityKeyColumns(data.serviceMetadata),
      name: data.evaluationRow["name"] as string,
      time: timeFields.db,
      timeUnixNano: timeFields.nano,
      metricPointType: data.metricPointType,
      aggregationTemporality: this.mapAggregationTemporality(
        data.aggregationTemporality,
      ),
      isMonotonic:
        data.isMonotonic === undefined ? null : Boolean(data.isMonotonic),
      attributes: data.evaluationRow["attributes"] as Dictionary<
        AttributeType | Array<AttributeType>
      >,
      attributeKeys: data.evaluationRow["attributeKeys"] as Array<string>,
      value: isStaleMarker
        ? null
        : valueFromInt !== null
          ? valueFromInt
          : valueFromDouble !== null
            ? valueFromDouble
            : sum,
      count: isStaleMarker ? null : count,
      sum: isStaleMarker ? null : sum,
      min: isStaleMarker ? null : min,
      max: isStaleMarker ? null : max,
      bucketCounts: isStaleMarker ? [] : bucketCounts,
      explicitBounds: explicitBounds,
      // ExponentialHistogram fields - 0/[] for other metric types.
      scale: scale === null ? 0 : scale,
      zeroCount: isStaleMarker || zeroCount === null ? 0 : zeroCount,
      positiveOffset: positiveBuckets.offset,
      positiveBucketCounts: isStaleMarker ? [] : positiveBuckets.bucketCounts,
      negativeOffset: negativeBuckets.offset,
      negativeBucketCounts: isStaleMarker ? [] : negativeBuckets.bucketCounts,
      // Summary fields - empty arrays for other metric types.
      summaryQuantiles: summaryQuantiles,
      summaryValues: isStaleMarker ? [] : summaryValues,
      traceId: exemplarTraceAndSpanIds.traceId,
      spanId: exemplarTraceAndSpanIds.spanId,
      retentionDate: getRetentionDateDb(ingestionStamp, retentionDays),
    };

    if (startTimeFields) {
      row["startTime"] = startTimeFields.db;
      row["startTimeUnixNano"] = startTimeFields.nano;
    } else {
      row["startTime"] = null;
      row["startTimeUnixNano"] = null;
    }

    return row;
  }

  /*
   * One-shot builder retained for callers that bypass the pipeline rules
   * (the synthetic host heartbeat). Behaviorally identical to the historical
   * monolithic buildMetricRow: it is exactly the evaluation half composed
   * with the completion half, with no rule application in between.
   */
  private static buildMetricRow(data: {
    datapoint: JSONObject;
    baseAttributes: Dictionary<AttributeType | Array<AttributeType>>;
    sortedBaseAttributeKeys?: Array<string> | undefined;
    projectId: ObjectID;
    primaryEntityId: ObjectID;
    serviceName: string;
    metricName: string;
    metricPointType: MetricPointType;
    aggregationTemporality?: OtelAggregationTemporality;
    isMonotonic?: boolean;
    serviceMetadata: TelemetryServiceMetadata;
  }): JSONObject {
    const evaluationRow: JSONObject = this.buildMetricEvaluationRow({
      datapoint: data.datapoint,
      baseAttributes: data.baseAttributes,
      sortedBaseAttributeKeys: data.sortedBaseAttributeKeys,
      metricName: data.metricName,
    });

    return this.completeMetricRow({
      evaluationRow: evaluationRow,
      datapoint: data.datapoint,
      projectId: data.projectId,
      primaryEntityId: data.primaryEntityId,
      metricPointType: data.metricPointType,
      serviceMetadata: data.serviceMetadata,
      ...(data.aggregationTemporality !== undefined
        ? { aggregationTemporality: data.aggregationTemporality }
        : {}),
      ...(typeof data.isMonotonic === "boolean"
        ? { isMonotonic: data.isMonotonic }
        : {}),
    });
  }

  /*
   * Newest datapoint timestamp across a resource's scopeMetrics, used
   * to stamp the synthetic host heartbeat with the batch's own scrape
   * time instead of the ingest wall clock. Walks every OTLP data shape
   * (the proto's `oneof data`) but reads only `timeUnixNano`, so the
   * extra pass is cheap relative to the full ingest transform. Returns
   * null when the batch carries no parseable datapoint timestamps.
   */
  private static async getMaxDatapointTimeUnixNano(
    scopeMetrics: JSONArray,
    eventLoopBudget: EventLoopBudget,
  ): Promise<number | null> {
    if (!Array.isArray(scopeMetrics)) {
      return null;
    }
    let max: number | null = null;
    for (const scopeMetric of scopeMetrics) {
      const metrics: JSONArray | undefined = (scopeMetric as JSONObject)?.[
        "metrics"
      ] as JSONArray | undefined;
      if (!metrics || !Array.isArray(metrics)) {
        continue;
      }
      for (const metric of metrics) {
        const metricObject: JSONObject | null = metric as JSONObject | null;
        if (!metricObject) {
          continue;
        }
        const metricTypeWrapper: JSONObject | undefined =
          (metricObject["sum"] as JSONObject | undefined) ||
          (metricObject["gauge"] as JSONObject | undefined) ||
          (metricObject["histogram"] as JSONObject | undefined) ||
          (metricObject["exponentialHistogram"] as JSONObject | undefined) ||
          (metricObject["summary"] as JSONObject | undefined);
        const dataPoints: JSONArray | undefined = metricTypeWrapper?.[
          "dataPoints"
        ] as JSONArray | undefined;
        if (!dataPoints || !Array.isArray(dataPoints)) {
          continue;
        }
        for (const datapoint of dataPoints) {
          /*
           * Per-item work here is tiny (one field read), but a single
           * batch can carry millions of datapoints across all resources:
           * the batch's budget is asked before each, so this pre-pass -
           * which runs before the main ingest loop - doesn't starve the
           * health probes.
           */
          if (eventLoopBudget.isSpent()) {
            await eventLoopBudget.handBack();
          }
          const raw: string | number | undefined = (datapoint as JSONObject)?.[
            "timeUnixNano"
          ] as string | number | undefined;
          /*
           * A float, for comparisons only: the heartbeat's time is clamped
           * from it, and up to 128 ns off cannot move it anywhere that
           * matters. Data points store their own times read exactly
           * (safeParseUnixNano).
           */
          let value: number | null = null;
          if (typeof raw === "number") {
            value = raw;
          } else if (typeof raw === "string") {
            value = Number.parseFloat(raw);
          }
          if (
            value !== null &&
            Number.isFinite(value) &&
            value > 0 &&
            (max === null || value > max)
          ) {
            max = value;
          }
        }
      }
    }
    return max;
  }

  private static safeParseUnixNano(
    value: string | number | undefined,
    context: string,
  ): MetricTimestamp {
    /*
     * An integer string - how OTLP/protobuf sends every time - is read
     * exactly: the Date, the stored nanoseconds and the DateTime text come
     * from its digits (OneUptimeDate.readExactUnixNano). A float of it read
     * them up to 128 ns off, and so the point a millisecond early or late -
     * one just before a whole second into the second after. Anything else is
     * read as before, below.
     */
    const exact: ExactUnixNano | null = OneUptimeDate.readExactUnixNano(value);

    if (exact !== null) {
      return {
        nano: exact.nano,
        db: OneUptimeDate.toClickhouseDateTime(exact.date),
        date: exact.date,
      };
    }

    /*
     * The current-time fallback is derived lazily: this runs per datapoint,
     * and the common case (a valid timeUnixNano on the datapoint) used to
     * pay a Date allocation + unix-nano conversion that was immediately
     * overwritten.
     */
    let numericValue: number | null = null;

    if (value !== undefined && value !== null) {
      try {
        if (typeof value === "string") {
          const parsed: number = Number.parseFloat(value);
          if (isNaN(parsed)) {
            throw new Error(`Invalid timestamp string: ${value}`);
          }
          numericValue = parsed;
        } else if (typeof value === "number") {
          if (!Number.isFinite(value)) {
            throw new Error(`Invalid timestamp number: ${value}`);
          }
          numericValue = value;
        }
      } catch (error) {
        logger.warn(
          `Error processing ${context}: ${error instanceof Error ? error.message : String(error)}, using current time`,
        );
        numericValue = null;
      }
    }

    if (numericValue === null) {
      numericValue = OneUptimeDate.getCurrentDateAsUnixNano();
    }

    const date: Date = OneUptimeDate.fromUnixNano(numericValue);
    const db: string = OneUptimeDate.toClickhouseDateTime(date);

    return {
      nano: Math.trunc(numericValue).toString(),
      db: db,
      date: date,
    };
  }

  private static toNumberOrNull(value: unknown): number | null {
    if (typeof value === "number") {
      return Number.isFinite(value) ? value : null;
    }

    if (typeof value === "string") {
      const parsed: number = Number.parseFloat(value);
      /*
       * `Number.isFinite` is stricter than `!isNaN`: it rejects both NaN
       * and +/-Infinity. OTLP histograms routinely contain "+Inf" as the
       * trailing explicitBound value when the histogram has an unbounded
       * final bucket; `parseFloat("Infinity")` returns `Infinity`, which
       * `isNaN` would accept and which then fails to serialize into the
       * ClickHouse JSONEachRow format with:
       *   Cannot read array from text, expected comma or end of array,
       *   found 'e': (while reading the value of key explicitBounds)
       * dropping the entire metrics batch. Filter non-finite values here
       * so they are coerced to null and then dropped by the caller's
       * `.filter(entry !== null)` step.
       */
      return Number.isFinite(parsed) ? parsed : null;
    }

    return null;
  }

  /*
   * Protobuf bodies (and gRPC) reach us through protobufjs with enums as
   * their string names, but OTLP/JSON encodes enums as integers per the
   * spec (1 = DELTA, 2 = CUMULATIVE) — which is what the collector's
   * `otlphttp` exporter sends with `encoding: json`. Accept both so JSON
   * metrics don't lose their temporality.
   */
  public static normalizeAggregationTemporality(
    temporality: unknown,
  ): OtelAggregationTemporality | undefined {
    switch (temporality) {
      case OtelAggregationTemporality.Delta:
      case 1:
      case "1":
        return OtelAggregationTemporality.Delta;
      case OtelAggregationTemporality.Cumulative:
      case 2:
      case "2":
        return OtelAggregationTemporality.Cumulative;
      default:
        return undefined;
    }
  }

  private static mapAggregationTemporality(
    temporality?: OtelAggregationTemporality,
  ): string | null {
    if (!temporality) {
      return null;
    }

    if (temporality === OtelAggregationTemporality.Cumulative) {
      return "Cumulative";
    }

    if (temporality === OtelAggregationTemporality.Delta) {
      return "Delta";
    }

    return null;
  }

  /**
   * Extract trace and span IDs from OTLP exemplars.
   * Takes the first exemplar that has a traceId.
   * OTLP sends trace_id and span_id as base64-encoded bytes.
   */
  private static extractExemplarIds(exemplars: JSONArray | undefined): {
    traceId: string | null;
    spanId: string | null;
  } {
    if (!exemplars || !Array.isArray(exemplars) || exemplars.length === 0) {
      return { traceId: null, spanId: null };
    }

    for (const exemplar of exemplars) {
      const exemplarObj: JSONObject = exemplar as JSONObject;
      const rawTraceId: string | undefined = exemplarObj["traceId"] as
        | string
        | undefined;

      if (!rawTraceId) {
        continue;
      }

      const traceId: string = this.convertBase64ToHexSafe(rawTraceId);

      if (!traceId) {
        continue;
      }

      const rawSpanId: string | undefined = exemplarObj["spanId"] as
        | string
        | undefined;
      const spanId: string = rawSpanId
        ? this.convertBase64ToHexSafe(rawSpanId)
        : "";

      return {
        traceId: traceId || null,
        spanId: spanId || null,
      };
    }

    return { traceId: null, spanId: null };
  }

  /*
   * OTLP/JSON sends exemplar trace/span ids as 16/32-char hex,
   * OTLP/protobuf as base64 — Text.convertOtlpIdToHex tells them apart
   * so hex ids are never base64-decoded into garbage, which would break
   * metric→trace exemplar navigation.
   */
  private static convertBase64ToHexSafe(value: string | undefined): string {
    return Text.convertOtlpIdToHex(value);
  }
}
