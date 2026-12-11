import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import SpanUtil from "Common/Server/Utils/Telemetry/SpanUtil";
import { TelemetryBatch } from "Common/Server/Utils/PatternWorkScope";
import { readDeploymentEnvironment } from "Common/Utils/Telemetry/DeploymentEnvironment";
import { readSessionIdFromAttributes } from "Common/Utils/Telemetry/CorrelationIdAttributes";
import {
  ScalarEntityKeys,
  TelemetryServiceMetadata,
  getScalarEntityKeyColumns,
} from "Common/Server/Services/OpenTelemetryIngestService";
import { ResourceEntityRef } from "Common/Server/Utils/Telemetry/TelemetryEntity";
import { EventLoopBudget } from "Common/Server/Utils/EventLoop";
import OtelPayloadDecoder from "../Utils/OtelPayloadDecoder";
import OneUptimeDate from "Common/Types/Date";
import OtlpLogRecordTimeUtil, {
  OtlpLogRecordTime,
  OtlpLogTimeSource,
} from "../Utils/OtlpLogRecordTime";
import BadRequestException from "Common/Types/Exception/BadRequestException";
import Text from "Common/Types/Text";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import Response from "Common/Server/Utils/Response";
import { QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS } from "Common/Server/Infrastructure/QueueUnavailable";
import Dictionary from "Common/Types/Dictionary";
import ObjectID from "Common/Types/ObjectID";
import { RumTelemetrySignal } from "Common/Types/Rum/RumTelemetrySignal";
import LogEventName, {
  LogEventNameAttributeKey,
} from "Common/Types/Log/LogEventName";
import {
  METRICKIT_HANG_DURATION_ATTRIBUTE,
  MobileAppFaultKind,
  getMobileAppFaultEventName,
  getMobileAppFaultKind,
  stampMetricKitDiagnosticEventName,
} from "Common/Utils/Telemetry/MobileAppFaults";
import { withAppInstallationId } from "Common/Types/Rum/MobileAppTelemetry";
import LlmLogEventsUtil from "Common/Utils/Telemetry/LlmLogEvents";
import LogSeverity, {
  logSeverityFromNumber,
  logSeverityNumberFromText,
} from "Common/Types/Log/LogSeverity";
import { resolveTelemetryRetentionInDays } from "Common/Types/Telemetry/TelemetryRetentionConfig";
import AnalyticsTableName from "Common/Types/AnalyticsDatabase/AnalyticsTableName";
import TelemetryUsageIngestTracker from "Common/Server/Utils/TelemetryUsage/TelemetryUsageIngestTracker";
import TelemetryIngestionBudgetBatchMeter from "Common/Server/Utils/Telemetry/TelemetryIngestionBudgetBatchMeter";
import {
  IngestionStamp,
  getIngestionStamp,
  getRetentionDateDb,
} from "Common/Server/Utils/Telemetry/IngestionTimestamp";
import TelemetryUtil, {
  AttributeType,
} from "Common/Server/Utils/Telemetry/Telemetry";
import { mergeOwnValues } from "Common/Utils/LookupTable";
import { JSONArray, JSONObject, JSONValue } from "Common/Types/JSON";
import logger, {
  getLogAttributesFromRequest,
  type RequestLike,
} from "Common/Server/Utils/Logger";
import CaptureSpan from "Common/Server/Utils/Telemetry/CaptureSpan";
import { readExceptionUserId } from "Common/Utils/Exceptions/ExceptionUserId";
import LogsQueueService from "./Queue/LogsQueueService";
import { DiscoveredResourceKinds } from "Common/Server/Utils/Telemetry/DiscoveredResourceIdCache";
import OtelIngestBaseService, {
  DatabaseServerResourceResolution,
} from "./OtelIngestBaseService";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import {
  TELEMETRY_EXCEPTION_FLUSH_BATCH_SIZE,
  TELEMETRY_LOG_EXCEPTION_EXTRACTION_ENABLED,
  TELEMETRY_LOG_FLUSH_BATCH_SIZE,
} from "../Config";
import LogService from "Common/Server/Services/LogService";
import ExceptionInstanceService from "Common/Server/Services/ExceptionInstanceService";
import ExceptionUtil, {
  OccurrenceFingerprints,
  TelemetryExceptionPayload,
} from "../Utils/Exception";
import AppleSymbolication from "Common/Server/Utils/Telemetry/AppleSymbolication";
import AppleCrashRegister, {
  RegisteredAppleCrash,
} from "Common/Server/Utils/Telemetry/AppleCrashRegister";
import {
  APPLE_CRASH_DUPLICATE_OF_ATTRIBUTE,
  APPLE_CRASH_REPORTER_ATTRIBUTE,
  AppleCrashSignature,
} from "Common/Utils/Telemetry/AppleCrashMatch";
import LogExceptionExtractor, {
  ExtractedLogException,
} from "Common/Server/Utils/Telemetry/LogExceptionExtractor";
import { SpanStatus } from "Common/Models/AnalyticsModels/Span";
import LogPipelineService, { LoadedPipeline } from "./LogPipelineService";
import LogDropFilterService, {
  LoadedLogDropFilter,
} from "./LogDropFilterService";
import LogScrubRuleService from "./LogScrubRuleService";
import { loadProjectConfigOrNone } from "../Utils/ProjectConfigLoad";
import { isScrubRulesUnreadable } from "../Utils/ScrubRulesUnreadable";
import LogScrubRule from "Common/Models/DatabaseModels/LogScrubRule";
import {
  CompiledScrubRule,
  withOwnPhoneAndSsnPatterns,
} from "Common/Server/Utils/Telemetry/ScrubEngine/CompiledScrubRule";
import DockerResourceService, {
  ParsedDockerResource,
} from "Common/Server/Services/DockerResourceService";
import PodmanResourceService, {
  ParsedPodmanResource,
} from "Common/Server/Services/PodmanResourceService";
import DockerSwarmResourceService, {
  ParsedDockerSwarmResource,
} from "Common/Server/Services/DockerSwarmResourceService";
import DockerSwarmClusterService from "Common/Server/Services/DockerSwarmClusterService";
import {
  extractInventoryResource,
  ExtractedInventoryRecord,
  INVENTORIED_RESOURCE_TYPES,
} from "Common/Types/Kubernetes/KubernetesInventoryExtractor";
import KubernetesInventoryBatch from "../Utils/KubernetesInventoryBatch";
import { getKubernetesObjectRefreshIntervalAttribute } from "Common/Types/Kubernetes/KubernetesObjectRefresh";
import {
  isKubernetesObjectLogRecord,
  trimKubernetesObjectLogBody,
} from "Common/Types/Kubernetes/KubernetesObjectTrim";
import {
  extractDockerInventoryResource,
  ExtractedDockerInventoryRecord,
  INVENTORY_KIND_ATTRIBUTE as DOCKER_INVENTORY_KIND_ATTRIBUTE,
  isInventoriedDockerKind,
} from "Common/Types/Docker/DockerInventoryExtractor";
import {
  extractPodmanInventoryResource,
  ExtractedPodmanInventoryRecord,
  INVENTORY_KIND_ATTRIBUTE as PODMAN_INVENTORY_KIND_ATTRIBUTE,
  isInventoriedPodmanKind,
} from "Common/Types/Podman/PodmanInventoryExtractor";
import {
  extractDockerSwarmInventoryResource,
  ExtractedDockerSwarmInventoryRecord,
  INVENTORY_KIND_ATTRIBUTE as DOCKER_SWARM_INVENTORY_KIND_ATTRIBUTE,
  isInventoriedDockerSwarmKind,
} from "Common/Types/DockerSwarm/DockerSwarmInventoryExtractor";
import TelemetryFanInWriter, {
  FanInSubmitResult,
  pushObservedAck,
} from "Common/Server/Utils/Telemetry/TelemetryFanInWriter";
import {
  ParsedKubernetesEvent,
  getKubernetesEventLogAttributes,
  getKubernetesEventLogTime,
  getKubernetesEventSeverityNumber,
  isKubernetesEventLogRecord,
  parseKubernetesEventFromLogBody,
} from "Common/Types/Kubernetes/KubernetesEvent";
import { extractObjectFromLogBody } from "Common/Types/Kubernetes/KubernetesObjectParser";
import {
  getOpenShiftStatusLogAttributes,
  isOpenShiftStatusLogRecord,
} from "Common/Types/Kubernetes/OpenShiftObjectAttributes";
import {
  ProxmoxBackupGuestResult,
  ProxmoxNotificationStamp,
  isProxmoxNotificationLogRecord,
  stampProxmoxNotification,
} from "Common/Utils/Proxmox/ProxmoxNotifications";
import ProxmoxResourceService, {
  ProxmoxGuestBackupResult,
} from "Common/Server/Services/ProxmoxResourceService";
import ProxmoxClusterService from "Common/Server/Services/ProxmoxClusterService";
import {
  OpenStackLogStamp,
  isOpenStackLogRecord,
  stampOpenStackLogRecord,
} from "Common/Utils/OpenStack/OpenStackLogs";
import OpenStackEventRecorder, {
  OpenStackEventBufferEntry,
} from "Common/Server/Utils/OpenStack/OpenStackEventRecorder";
import OpenStackLogDefaults from "Common/Server/Utils/OpenStack/OpenStackLogDefaults";
import { CloudAppTelemetrySignal } from "Common/Types/Cloud/CloudAppTelemetrySignal";
import {
  EXCEPTION_SOURCE_ATTRIBUTE,
  ExceptionSource,
} from "Common/Types/Telemetry/ExceptionSource";
import TelemetryIngestAttribution from "Common/Server/Utils/Telemetry/TelemetryIngestAttribution";
import { countOtlpLogRecords } from "Common/Utils/Telemetry/OtlpRecordCount";
import SecurityAddressVaultWriter, {
  SecurityAddressVaultBatch,
} from "Common/Server/Utils/SecurityEvent/AddressVault/SecurityAddressVaultWriter";
import SecurityUserVaultWriter, {
  SecurityUserVaultBatch,
} from "Common/Server/Utils/SecurityEvent/UserVault/SecurityUserVaultWriter";

/*
 * What stamping a Kubernetes event changed beside its attributes: the
 * severity it is stored with, and - when the record came without a time -
 * when the Event last happened (null keeps the time the record has).
 */
export interface KubernetesEventLogStamp {
  severityNumber: number;
  time: Date | null;
}

const INVENTORIED_TYPE_SET: Set<string> = new Set(
  INVENTORIED_RESOURCE_TYPES.map((t: string) => {
    return t.toLowerCase();
  }),
);

/*
 * Every SeverityNumber in ProtoFiles/OTel/v1/logs.proto, by the enum name a
 * protobuf or gRPC body carries (see normalizeSeverityNumber). A Map rather
 * than an object literal so a name like "constructor" cannot resolve to an
 * Object.prototype member.
 */
const SEVERITY_NUMBER_BY_OTLP_NAME: ReadonlyMap<string, number> = new Map([
  ["SEVERITY_NUMBER_UNSPECIFIED", 0],
  ["SEVERITY_NUMBER_TRACE", 1],
  ["SEVERITY_NUMBER_TRACE2", 2],
  ["SEVERITY_NUMBER_TRACE3", 3],
  ["SEVERITY_NUMBER_TRACE4", 4],
  ["SEVERITY_NUMBER_DEBUG", 5],
  ["SEVERITY_NUMBER_DEBUG2", 6],
  ["SEVERITY_NUMBER_DEBUG3", 7],
  ["SEVERITY_NUMBER_DEBUG4", 8],
  ["SEVERITY_NUMBER_INFO", 9],
  ["SEVERITY_NUMBER_INFO2", 10],
  ["SEVERITY_NUMBER_INFO3", 11],
  ["SEVERITY_NUMBER_INFO4", 12],
  ["SEVERITY_NUMBER_WARN", 13],
  ["SEVERITY_NUMBER_WARN2", 14],
  ["SEVERITY_NUMBER_WARN3", 15],
  ["SEVERITY_NUMBER_WARN4", 16],
  ["SEVERITY_NUMBER_ERROR", 17],
  ["SEVERITY_NUMBER_ERROR2", 18],
  ["SEVERITY_NUMBER_ERROR3", 19],
  ["SEVERITY_NUMBER_ERROR4", 20],
  ["SEVERITY_NUMBER_FATAL", 21],
  ["SEVERITY_NUMBER_FATAL2", 22],
  ["SEVERITY_NUMBER_FATAL3", 23],
  ["SEVERITY_NUMBER_FATAL4", 24],
]);

const MAX_OTLP_SEVERITY_NUMBER: number = 24;

// Plain decimal digits only: no sign, fraction, exponent, hex or padding.
const NUMERIC_SEVERITY_STRING: RegExp = /^[0-9]+$/;

class LogStorageFlushError extends Error {
  public constructor(error: unknown) {
    const message: string =
      error instanceof Error ? error.message : String(error);
    super(`Failed to flush logs to ClickHouse: ${message}`);
    this.name = "LogStorageFlushError";

    if (error instanceof Error && error.stack) {
      this.stack = `${this.stack}\nCaused by: ${error.stack}`;
    }
  }
}

export default class OtelLogsIngestService extends OtelIngestBaseService {
  /*
   * Hand accumulated log rows to the shared fan-in writer, which batches
   * them ACROSS jobs and inserts through a small per-pod concurrency gate
   * (see TelemetryFanInWriter). Awaiting this method is only the writer's
   * acceptance/backpressure gate — durability acks land in `pendingAcks`
   * and MUST be awaited before the job completes (ack-after-flush).
   */
  private static async submitLogsBuffer(
    logs: Array<JSONObject>,
    pendingAcks: Array<Promise<void>>,
    force: boolean = false,
  ): Promise<void> {
    while (
      logs.length >= TELEMETRY_LOG_FLUSH_BATCH_SIZE ||
      (force && logs.length > 0)
    ) {
      const batch: Array<JSONObject> = logs.splice(
        0,
        Math.min(logs.length, TELEMETRY_LOG_FLUSH_BATCH_SIZE),
      );

      if (batch.length === 0) {
        continue;
      }

      const submission: FanInSubmitResult = await TelemetryFanInWriter.submit(
        LogService,
        batch,
      );
      void submission.flushed.then(
        () => {
          TelemetryUsageIngestTracker.recordRows({
            tableName: AnalyticsTableName.Log,
            rows: batch,
            timestampColumn: "time",
          });
        },
        () => {
          // Do not meter rows whose ClickHouse flush failed.
        },
      );
      pushObservedAck(pendingAcks, submission.flushed, (error: Error) => {
        return new LogStorageFlushError(error);
      });
    }
  }

  /*
   * Submit log-derived ClickHouse ExceptionInstance rows to the fan-in
   * writer. Mirrors OtelTracesIngestService.submitExceptionsBuffer so the
   * two ingest paths write exception instances identically.
   */
  private static async submitExceptionsBuffer(
    exceptions: Array<JSONObject>,
    pendingAcks: Array<Promise<void>>,
    force: boolean = false,
  ): Promise<void> {
    while (
      exceptions.length >= TELEMETRY_EXCEPTION_FLUSH_BATCH_SIZE ||
      (force && exceptions.length > 0)
    ) {
      const batch: Array<JSONObject> = exceptions.splice(
        0,
        Math.min(exceptions.length, TELEMETRY_EXCEPTION_FLUSH_BATCH_SIZE),
      );

      if (batch.length === 0) {
        continue;
      }

      // Each occurrence stored under its exception's fingerprint (v1 or v2).
      await ExceptionUtil.assignRowGroupFingerprints(batch);

      const submission: FanInSubmitResult = await TelemetryFanInWriter.submit(
        ExceptionInstanceService,
        batch,
      );
      void submission.flushed.then(
        () => {
          TelemetryUsageIngestTracker.recordRows({
            tableName: AnalyticsTableName.ExceptionInstance,
            rows: batch,
            timestampColumn: "time",
          });
        },
        () => {
          // Do not meter rows whose ClickHouse flush failed.
        },
      );
      pushObservedAck(pendingAcks, submission.flushed, (error: Error) => {
        return new LogStorageFlushError(error);
      });
    }
  }

  @CaptureSpan()
  public static async ingestLogs(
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
        await LogsQueueService.addLogIngestJob(req as TelemetryRequest);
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
  public static async processLogsFromQueue(req: ExpressRequest): Promise<void> {
    await this.processLogsAsync(req);
  }

  @CaptureSpan()
  @TelemetryBatch()
  private static async processLogsAsync(req: ExpressRequest): Promise<void> {
    /*
     * Durability acks from the fan-in writer, one per submitted batch. The
     * job only completes once every ack has resolved (ack-after-flush), so
     * a payload whose rows never landed fails and is retried by BullMQ.
     * Declared outside the try so the catch can settle them — an error
     * thrown mid-processing must not leave rejected acks unobserved.
     */
    const pendingAcks: Array<Promise<void>> = [];

    try {
      const resourceLogs: JSONArray = req.body["resourceLogs"] as JSONArray;

      if (!resourceLogs || !Array.isArray(resourceLogs)) {
        /*
         * Nothing to ingest: the payload carried no resourceLogs (a
         * body that expired before the worker ran fails its job
         * instead, with TelemetryBodyMissingError). Skip, do NOT
         * throw: this runs in the worker after the 200 was already sent, so
         * throwing only burns retries (the body won't reappear) and masks
         * the real first-attempt error behind "Invalid resourceLogs format".
         */
        logger.warn("No resourceLogs to ingest (empty body); skipping batch.");
        logger.warn(getLogAttributesFromRequest(req as RequestLike));
        return;
      }

      /*
       * Canonicalize host.name casing so the resolved hostIdentifier and
       * the stored resource.host.name attribute share one casing and the
       * host-detail Logs tab keeps matching via the fast query path.
       */
      OtelIngestBaseService.normalizeHostNameAttributesInPlace(resourceLogs);

      // Whose telemetry the batch is: null for most projects (#6355, #6386).
      const attribution: TelemetryIngestAttribution | null =
        (req as TelemetryRequest).telemetryIngestAttribution || null;
      const budgetMeter: TelemetryIngestionBudgetBatchMeter | null =
        (req as TelemetryRequest).telemetryIngestionBudgetMeter || null;

      const dbLogs: Array<JSONObject> = [];
      /*
       * Exceptions detected inside logs (explicit OTel exception.* attributes,
       * or a stack trace in an error/fatal body). Buffered and flushed exactly
       * like the trace span-event exception path: ClickHouse ExceptionInstance
       * rows in dbExceptions, and batched Postgres TelemetryException upserts in
       * pendingExceptionUpserts — so log-derived and span-derived exceptions
       * share fingerprints and land in the same Issues view.
       */
      const dbExceptions: Array<JSONObject> = [];
      const pendingExceptionUpserts: Array<TelemetryExceptionPayload> = [];
      const serviceDictionary: Dictionary<TelemetryServiceMetadata> = {};
      let totalLogsProcessed: number = 0;

      /*
       * The k8s object snapshots of the batch, by cluster: written to the
       * KubernetesResource and KubernetesContainer inventory once per batch,
       * and the Log rows of those that may be unchanged, held until the
       * batch knows (#12488). Populated only when a log record carries the
       * k8sobjects attribute set; otherwise zero cost.
       */
      const k8sInventory: KubernetesInventoryBatch =
        new KubernetesInventoryBatch();

      /*
       * Docker inventory buffer keyed by docker host ID. Populated only
       * when a log record carries the Docker agent's snapshot envelope
       * attribute (oneuptime.docker.kind).
       */
      const dockerInventoryBuffer: Map<
        string,
        Array<ParsedDockerResource>
      > = new Map();

      /*
       * Podman inventory buffer keyed by podman host ID. Populated only
       * when a log record carries the Podman agent's snapshot envelope
       * attribute (oneuptime.podman.kind).
       */
      const podmanInventoryBuffer: Map<
        string,
        Array<ParsedPodmanResource>
      > = new Map();

      /*
       * Docker Swarm inventory buffer keyed by swarm cluster ID.
       * Populated only when a log record carries the Docker Swarm
       * agent's snapshot envelope attribute (oneuptime.dockerswarm.kind).
       */
      const dockerSwarmInventoryBuffer: Map<
        string,
        Array<ParsedDockerSwarmResource>
      > = new Map();

      /*
       * Proxmox VE's own notifications (ProxmoxNotifications), keyed by
       * cluster ID: each backup job's guests, written to the inventory as
       * their last backup, and the newest notification's time.
       */
      const proxmoxBackupBuffer: Map<
        string,
        Array<ProxmoxGuestBackupResult>
      > = new Map();
      const proxmoxNotificationTimes: Map<string, Date> = new Map();

      /*
       * An OpenStack cloud's notifications, keyed by cloud ID: what each one said
       * happened to which part, for its feed, its charts and its inventory.
       */
      const openStackEventBuffer: Map<string, OpenStackEventBufferEntry> =
        new Map();
      let holdsOpenStackRecords: boolean = false;

      // Load pipelines, drop filters, and scrub rules once per batch
      const projectId: ObjectID = (req as TelemetryRequest).projectId;
      /*
       * Stamped verbatim onto every row. Serialized once per batch instead
       * of per record — ObjectID.toString() on the hot row-build path was
       * pure repeated work.
       */
      const projectIdString: string = projectId.toString();
      /*
       * Each on its own: one that cannot be read is skipped (#12281) - but
       * for scrub rules the project is known to have, which fail the batch,
       * to be tried again (#12550).
       */
      const [loadedPipelines, loadedDropFilters, loadedScrubRules]: [
        Array<LoadedPipeline>,
        Array<LoadedLogDropFilter>,
        Awaited<ReturnType<typeof LogScrubRuleService.loadScrubRules>>,
      ] = await Promise.all([
        loadProjectConfigOrNone({
          surface: "OTLP logs",
          what: "log pipelines",
          projectId: projectId,
          load: (): Promise<Array<LoadedPipeline>> => {
            return LogPipelineService.loadPipelines(projectId);
          },
          none: [],
        }),
        loadProjectConfigOrNone({
          surface: "OTLP logs",
          what: "log drop filters",
          projectId: projectId,
          load: (): Promise<Array<LoadedLogDropFilter>> => {
            return LogDropFilterService.loadDropFilters(projectId);
          },
          none: [],
        }),
        loadProjectConfigOrNone({
          surface: "OTLP logs",
          what: "log scrub rules",
          projectId: projectId,
          load: (): Promise<
            Awaited<ReturnType<typeof LogScrubRuleService.loadScrubRules>>
          > => {
            return LogScrubRuleService.loadScrubRules(projectId);
          },
          none: [],
        }),
      ]);

      /*
       * The addresses and users this batch's Hash rules hide, kept for
       * Security Events' vaults when Security Events reads the project's
       * logs (#10395, #10632): null - and nothing kept - otherwise.
       * Both vault initializers are independent, so start them in parallel.
       */
      const [addressVault, userVault]: [
        SecurityAddressVaultBatch | null,
        SecurityUserVaultBatch | null,
      ] = await Promise.all([
        SecurityAddressVaultWriter.startBatch({
          projectId: projectId,
          signal: "log",
          scrubRules: loadedScrubRules,
        }),
        SecurityUserVaultWriter.startBatch({
          projectId: projectId,
          signal: "log",
          scrubRules: loadedScrubRules,
        }),
      ]);

      /*
       * The event loop is handed back by the time the work took, not every
       * so many records: a record's work grows with what it carries - up to
       * 10,000 values inside its lists and maps, each read by every scrub
       * rule - so 500 large records held the loop for seconds. One budget
       * for the batch, asked before each resource, scope and record
       * (Common/Server/Utils/EventLoop.ts).
       */
      const eventLoopBudget: EventLoopBudget = new EventLoopBudget();

      for (const resourceLog of resourceLogs) {
        try {
          if (eventLoopBudget.isSpent()) {
            await eventLoopBudget.handBack();
          }
          const resourceAttributes_raw: JSONArray =
            ((resourceLog["resource"] as JSONObject)?.[
              "attributes"
            ] as JSONArray) || [];

          /*
           * Canonicalise cloud.platform on the wire shape before the
           * auto-discovery gates read it and before it is flattened onto
           * every row — see OtelIngestBaseService.normalizeCloudPlatformAttribute.
           */
          this.normalizeCloudPlatformAttribute(resourceAttributes_raw);
          this.stampServerlessFunctionNameAttribute(resourceAttributes_raw);

          // Producer-declared entities (authoritative when present).
          const resourceEntityRefs: Array<ResourceEntityRef> =
            OtelPayloadDecoder.getEntityRefsFromResource(
              resourceLog["resource"] as JSONObject | undefined,
            );

          /*
           * A collector-contrib DB receiver names itself in its scope
           * (`.../receiver/postgresqlreceiver`); that engine is the hint
           * the database gate needs to accept a receiver batch that
           * carries no explicit `db.system.name`.
           */
          const databaseReceiverSystemHint: string | null =
            this.getDatabaseReceiverSystemHintFromScopes(
              resourceLog["scopeLogs"] as JSONArray | undefined,
            );

          /*
           * Auto-discover Kubernetes cluster, Docker host, Proxmox
           * cluster, VMware vCenter, Ceph cluster and database server from
           * resource attributes. They look at disjoint attributes and don't
           * share state, so we issue all Postgres lookups concurrently
           * and only wait once. The cluster id is also what the
           * inventory hook below keys its buffer on. (There is no
           * VMware inventory hook on the logs path: ESXi syslog
           * forwarded through the agent attaches to the vCenter purely
           * through the primary-entity routing below.)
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
            /*
             * Array syslog forwarded through the Storage Array Agent
             * attaches to the array purely through the primary-entity
             * routing below — there is no inventory hook on the logs path.
             */
            this.autoDiscoverStorageArray({
              projectId,
              attributes: resourceAttributes_raw,
            }),
            /*
             * Logs that name an XCP-ng pool (xcp_ng.pool.id: a host's syslog
             * forwarded through a collector that stamps it) attach to the
             * pool through the primary-entity routing below.
             */
            this.autoDiscoverXcpNgPool({
              projectId,
              attributes: resourceAttributes_raw,
            }),
            this.autoDiscoverDockerSwarmCluster({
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
           * The same pure gate autoDiscoverDatabaseServer ran: it names the
           * rows, and its endpoint keys them when no row claimed the batch
           * by id — even when no row exists for it (a LOCAL-scope
           * endpoint). The resolved row's key is added by the resolver.
           * Logs carry no host metrics, so a database batch is always the
           * database's.
           */
          const databaseServerResource: DatabaseServerResourceResolution | null =
            this.resolveDatabaseServerResource({
              attributes: resourceAttributes_raw,
              receiverSystemHint: databaseReceiverSystemHint,
            });
          const databaseServerName: string | null =
            this.getDatabaseServerDisplayName(databaseServerResource);

          /*
           * Docker Swarm inventory eligibility — the agent's inventory
           * poller tags each JSON-line log record with
           * `oneuptime.dockerswarm.kind`. Per-record check happens in the
           * loop below; zero cost on non-inventory batches.
           */
          const isDockerSwarmInventoryEligible: boolean =
            Boolean(dockerSwarmClusterId);

          /*
           * The OTel k8sobjects receiver tags each log record (not the
           * resource envelope) with `k8s.resource.name` (plural lowercase
           * kind). We check that per-record inside the loop below and
           * only parse when the cluster is known and the kind is
           * inventoried — zero cost on non-k8sobjects batches.
           */
          const isK8sInventoryEligible: boolean = Boolean(kubernetesClusterId);

          /*
           * Docker inventory eligibility — same shape as the K8s gate.
           * Per-record check happens inside the loop below since the
           * agent tags each line individually.
           */
          const isDockerInventoryEligible: boolean = Boolean(dockerHostId);

          /*
           * Podman inventory eligibility — same shape as the Docker gate.
           * Per-record check happens inside the loop below since the
           * agent tags each line individually.
           */
          const isPodmanInventoryEligible: boolean = Boolean(podmanHostId);

          /*
           * Generic Host auto-discovery and the independent serverless,
           * cloud-resource, and RUM auto-discoveries run concurrently to
           * avoid serializing four separate cache/DB round-trips per resource.
           */
          const [
            hostId,
            serverlessFunctionId,
            cloudResourceId,
            rumApplicationId,
          ]: [
            ObjectID | null,
            ObjectID | null,
            ObjectID | null,
            ObjectID | null,
          ] = await Promise.all([
            this.autoDiscoverHost({
              projectId,
              attributes: resourceAttributes_raw,
              hasInfraSignal: false,
              dockerHostId,
              podmanHostId,
              kubernetesClusterId,
              databaseServerId,
            }),
            this.autoDiscoverServerless({
              projectId,
              attributes: resourceAttributes_raw,
            }),
            this.autoDiscoverCloudResource({
              projectId,
              attributes: resourceAttributes_raw,
              signal: CloudAppTelemetrySignal.Logs,
            }),
            this.autoDiscoverRum({
              projectId,
              attributes: resourceAttributes_raw,
              signal: RumTelemetrySignal.Logs,
            }),
          ]);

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
              databaseServerId,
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
              records: countOtlpLogRecords(resourceLog),
            }))
          ) {
            budgetMeter?.recordDroppedRows();
            continue;
          }

          /*
           * Loop-invariant row stamps, resolved once per resource instead
           * of once per record: every record below carries the same
           * primary entity, and its ObjectID serialization never changes.
           */
          const primaryEntityId: ObjectID = serviceMetadata.primaryEntityId!;
          const primaryEntityIdString: string = primaryEntityId.toString();
          const resourceEntityKeys: Array<string> =
            serviceMetadata.entityKeys || [];
          const resourceScalarEntityKeys: ScalarEntityKeys =
            getScalarEntityKeyColumns(serviceMetadata);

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
          const scopeLogs: JSONArray = resourceLog["scopeLogs"] as JSONArray;

          if (!scopeLogs || !Array.isArray(scopeLogs)) {
            logger.warn("Invalid scopeLogs format, skipping resource log");
            continue;
          }

          for (const scopeLog of scopeLogs) {
            try {
              if (eventLoopBudget.isSpent()) {
                await eventLoopBudget.handBack();
              }
              const logRecords: JSONArray = scopeLog["logRecords"] as JSONArray;

              if (!logRecords || !Array.isArray(logRecords)) {
                logger.warn("Invalid logRecords format, skipping scope log");
                continue;
              }

              /*
               * The scope envelope is invariant for every record under this
               * scopeLog, so its `scope.`-prefixed key map is built once
               * here instead of once per log record. Merged LAST into each
               * record's attribute map below, which preserves the historical
               * precedence: scope keys overwrite resource and record
               * attributes on collision.
               */
              const prefixedScopeAttributes: Dictionary<
                AttributeType | Array<AttributeType>
              > = TelemetryUtil.getPrefixedScopeAttributes(
                scopeLog["scope"] as JSONObject | undefined,
              );

              for (const log of logRecords) {
                try {
                  if (eventLoopBudget.isSpent()) {
                    await eventLoopBudget.handBack();
                  }

                  /*
                   * One fresh attribute map per record (downstream scrub /
                   * pipeline transforms mutate it, so records must never
                   * share one), merged from ordered sources - same
                   * key-collision winners (resource < record attributes <
                   * scope.*) and same key order as the historical spread +
                   * per-record scope loop - while the scope prefixing
                   * happens once per scopeLog (see above). mergeOwnValues
                   * keeps a record attribute named __proto__ as a key, and
                   * copies by spread, which costs a twentieth of the
                   * key-by-key Object.assign it replaces (#6086).
                   */
                  const attributesObject: Dictionary<
                    AttributeType | Array<AttributeType>
                  > = mergeOwnValues<AttributeType | Array<AttributeType>>(
                    resourceAttributes,
                    TelemetryUtil.getAttributes({
                      items: (log["attributes"] as JSONArray) || [],
                      prefixKeysWithString: "",
                    }),
                    prefixedScopeAttributes,
                  );

                  /*
                   * An event sent by a newer SDK names itself in the
                   * record's event name field rather than in the
                   * `event.name` attribute older SDKs and most
                   * instrumentations set: stamp it there when the record
                   * does not set the attribute, so every event is found by
                   * one key (the Logs page, filters, the AI conversations
                   * read of GenAI events).
                   */
                  LogEventName.stampOnAttributes(attributesObject, log);

                  /*
                   * opentelemetry-swift 2.3.0 named a MetricKit diagnostic
                   * (an iOS crash or hang) only in its `name` attribute;
                   * later versions set the event name field too. Stamped
                   * the same way, so both are found by `event.name`.
                   */
                  stampMetricKitDiagnosticEventName(attributesObject);

                  /*
                   * A GenAI inference event's messages, held as their JSON
                   * text - as the Log table stores them, and as a span holds
                   * them - so the scrub rules below mask what was said on
                   * the logs signal as the traces' rules do on a span.
                   */
                  LlmLogEventsUtil.holdContentAsText(attributesObject);

                  /*
                   * `attributeKeys` is stored as a ClickHouse Array column
                   * and used downstream only as an unordered set (for
                   * "has this attribute?" checks). Skip the sort the
                   * shared TelemetryUtil.getAttributeKeys helper does:
                   * for a ~100-attr log row a single Object.keys is
                   * O(N), the sort is O(N log N), and with thousands
                   * of records per batch that sort cost was visible
                   * on flamegraphs.
                   */
                  let attributeKeys: Array<string> =
                    Object.keys(attributesObject);

                  /*
                   * When the record happened: its own time, else - OTLP's
                   * rule - the time its SDK or collector observed it, else
                   * when it arrived (OtlpLogRecordTime). timeUnixNano is
                   * that time in whole nanoseconds, which the time column's
                   * fraction and the timeUnixNano column are written from,
                   * and timeDate its Date, from the same read: an integer
                   * string's exact digits (a float of one was up to 128 ns
                   * off and its Date a millisecond early or late), or the
                   * float of a number or other text.
                   */
                  const recordTime: OtlpLogRecordTime =
                    OtlpLogRecordTimeUtil.read({
                      timeUnixNano: log["timeUnixNano"],
                      observedTimeUnixNano: log["observedTimeUnixNano"],
                    });
                  let timeUnixNano: number | string = recordTime.timeUnixNano;
                  let timeDate: Date = recordTime.timeDate;
                  /*
                   * Whether the record said when it happened. An observed
                   * time is when a reader saw it, so a time the record's
                   * body says - a Kubernetes Event's, an OpenStack line's -
                   * still wins over it, as it did over the arrival time.
                   */
                  const hasRecordTime: boolean =
                    recordTime.source === OtlpLogTimeSource.Record;

                  /*
                   * The record's severityNumber, or - for a record that
                   * sets only its severityText - the number that text
                   * names (issue #8248). A number the record sets always
                   * wins over its text.
                   */
                  let logSeverityNumber: number = this.normalizeSeverityNumber(
                    log["severityNumber"],
                  );

                  if (logSeverityNumber === 0) {
                    logSeverityNumber = this.severityNumberFromText(
                      log["severityText"],
                    );
                  }

                  /*
                   * A Kubernetes object's record from an agent not yet
                   * upgraded: stored, and read into the inventory, without
                   * its managedFields and kubectl's last-applied copy, as
                   * an upgraded agent sends it (#12489). Any other log
                   * costs one attribute lookup.
                   */
                  if (isKubernetesObjectLogRecord(attributesObject)) {
                    try {
                      trimKubernetesObjectLogBody(log["body"]);
                    } catch {
                      // A body the trim cannot read is stored as it came.
                    }
                  }

                  let body: string = "";
                  try {
                    const logBody: JSONObject = log["body"] as JSONObject;
                    if (
                      logBody &&
                      typeof logBody === "object" &&
                      (logBody["stringValue"] || logBody["string_value"])
                    ) {
                      body = (logBody["stringValue"] ||
                        logBody["string_value"]) as string;
                    } else if (typeof log["body"] === "string") {
                      body = log["body"] as string;
                    } else {
                      body = JSON.stringify(log["body"] || "");
                    }
                  } catch (bodyError) {
                    logger.warn(
                      `Error processing log body: ${bodyError instanceof Error ? bodyError.message : String(bodyError)}`,
                    );
                    body = String(log["body"] || "");
                  }

                  /*
                   * A Kubernetes event (the agent's k8sobjects watch):
                   * stamp what the Event says onto the record - its type,
                   * reason, message, object, namespace, source and count -
                   * store a Warning as a Warning, and date the record when
                   * the Event last happened. Before the drop filters and
                   * the pipelines, so they see it as the pages do: a drop
                   * filter on Information logs no longer takes the
                   * cluster's warnings with it. Only k8sobjects Event
                   * records are read; any other log costs one attribute
                   * lookup.
                   */
                  if (isKubernetesEventLogRecord(attributesObject) && body) {
                    const kubernetesEventStamp: KubernetesEventLogStamp | null =
                      this.stampKubernetesEvent({
                        attributes: attributesObject,
                        body: body,
                        severityNumber: logSeverityNumber,
                        hasRecordTime: hasRecordTime,
                      });

                    if (kubernetesEventStamp) {
                      attributeKeys = Object.keys(attributesObject);
                      logSeverityNumber = kubernetesEventStamp.severityNumber;

                      if (kubernetesEventStamp.time) {
                        timeDate = kubernetesEventStamp.time;
                        timeUnixNano = OneUptimeDate.toUnixNano(timeDate);
                      }
                    }
                  }

                  /*
                   * A ClusterOperator or ClusterVersion the agent's
                   * openshift preset pulls: stamp its state and conditions
                   * onto the record, which the OpenShift alert templates
                   * filter on. Before the drop filters and the pipelines,
                   * as for Events. Only those two resource types are read.
                   */
                  if (isOpenShiftStatusLogRecord(attributesObject) && body) {
                    if (
                      this.stampOpenShiftStatus({
                        attributes: attributesObject,
                        body: body,
                      })
                    ) {
                      attributeKeys = Object.keys(attributesObject);
                    }
                  }

                  /*
                   * A notification Proxmox VE sent through the webhook
                   * target OneUptime's guide sets up: stored with the
                   * severity Proxmox gave it (the template can only write
                   * the word), and a backup job's guests remembered as each
                   * guest's last backup. Any other log costs one attribute
                   * lookup.
                   */
                  if (isProxmoxNotificationLogRecord(attributesObject)) {
                    const proxmoxStamp: ProxmoxNotificationStamp | null =
                      stampProxmoxNotification({
                        attributes: attributesObject,
                        body: body,
                      });

                    if (proxmoxStamp) {
                      logSeverityNumber = proxmoxStamp.severityNumber;

                      if (proxmoxClusterId) {
                        this.bufferProxmoxNotification({
                          clusterIdStr: proxmoxClusterId.toString(),
                          stamp: proxmoxStamp,
                          at: timeDate,
                          backupBuffer: proxmoxBackupBuffer,
                          notificationTimes: proxmoxNotificationTimes,
                        });
                      }
                    }
                  }

                  /*
                   * A line an OpenStack service wrote: what it says as attributes,
                   * its level as its severity, its secrets gone from its body before
                   * anything else reads it, and what it says happened if it is a
                   * notification. Before the drop filters, which read the level and
                   * the event it is stamped with. Any other log costs one lookup.
                   */
                  let openStackStamp: OpenStackLogStamp | null = null;

                  if (isOpenStackLogRecord(attributesObject)) {
                    holdsOpenStackRecords = true;
                    openStackStamp = stampOpenStackLogRecord({
                      attributes: attributesObject,
                      body: body,
                      severityNumber: logSeverityNumber,
                    });

                    Object.assign(attributesObject, openStackStamp.attributes);

                    for (const removed of openStackStamp.removedAttributes) {
                      delete attributesObject[removed];
                    }

                    attributeKeys = Object.keys(attributesObject);
                    body = openStackStamp.body;

                    if (openStackStamp.severityNumber !== null) {
                      logSeverityNumber = openStackStamp.severityNumber;
                    }

                    if (openStackStamp.time && !hasRecordTime) {
                      timeDate = openStackStamp.time;
                      timeUnixNano = OneUptimeDate.toUnixNano(timeDate);
                    }
                  }

                  const severityText: LogSeverity =
                    this.getSeverityText(logSeverityNumber);

                  /*
                   * When the inventory hooks below saw a resource: the
                   * record's own time, else when it arrived - not its
                   * observed time, which the log row is now stored at
                   * (#6395). The agents' snapshots - the k8sobjects pull,
                   * the Swarm agent's snapshot file - send only an observed
                   * time, off the agent's clock, while the stale sweep
                   * deletes a resource the server's clock has not seen for
                   * 15 minutes (CleanupStaleResources): an agent whose clock
                   * ran 15 minutes behind would lose its whole inventory.
                   */
                  const inventorySeenAt: Date =
                    recordTime.source === OtlpLogTimeSource.Observed
                      ? OneUptimeDate.getCurrentDate()
                      : timeDate;

                  /*
                   * A live k8s object's record whose Log row waits until
                   * the batch knows whether the object changed (#12488).
                   */
                  let heldK8sRecord: ExtractedInventoryRecord | null = null;

                  /*
                   * Kubernetes inventory hook: convert the k8sobjects log
                   * body into a row for the inventory upsert. Buffered per
                   * cluster and flushed once per request batch below. The
                   * upsert never moves a resource's lastSeenAt back, so a
                   * snapshot with a time of its own that arrives after a
                   * newer one does not undo it; one with only an observed
                   * time is seen when it is read here (inventorySeenAt).
                   *
                   * k8s.resource.name sits on each log record (not the
                   * resource envelope), so we read it from the record's
                   * attributes dictionary built a few lines above.
                   */
                  if (isK8sInventoryEligible && kubernetesClusterId && body) {
                    const recordK8sResourceType: unknown =
                      attributesObject["k8s.resource.name"];
                    if (
                      typeof recordK8sResourceType === "string" &&
                      INVENTORIED_TYPE_SET.has(
                        recordK8sResourceType.toLowerCase(),
                      )
                    ) {
                      try {
                        const parsed: ExtractedInventoryRecord | null =
                          extractInventoryResource({
                            resourceType: recordK8sResourceType,
                            logBody: body,
                            lastSeenAt: inventorySeenAt,
                            refreshInterval:
                              getKubernetesObjectRefreshIntervalAttribute(
                                attributesObject,
                              ),
                          });
                        if (parsed) {
                          k8sInventory.add({
                            kubernetesClusterId: kubernetesClusterId,
                            record: parsed,
                          });

                          /*
                           * Nearly every object a pull sends is the one
                           * the last pull sent: its Log row is kept only
                           * if the object changed since its row was last
                           * written in full, or that was about an hour
                           * ago. A ClusterOperator's or ClusterVersion's
                           * is kept every time: the OpenShift alert
                           * templates count them.
                           */
                          if (
                            KubernetesInventoryBatch.canHoldLogRow(parsed) &&
                            !isOpenShiftStatusLogRecord(attributesObject)
                          ) {
                            heldK8sRecord = parsed;
                          }
                        }
                      } catch (invErr) {
                        // Inventory parsing must never fail log ingest.
                        logger.warn(
                          `K8s inventory parse failed for resourceType=${recordK8sResourceType}: ${invErr instanceof Error ? invErr.message : String(invErr)}`,
                        );
                      }
                    }
                  }

                  /*
                   * Docker inventory hook: the agent's snapshot script
                   * emits each container/image/network/volume as a JSON
                   * envelope tagged with `oneuptime.docker.kind`. We
                   * route these into the DockerResource inventory table
                   * exactly like the K8s flow above.
                   */
                  if (isDockerInventoryEligible && dockerHostId && body) {
                    const recordDockerKind: unknown =
                      attributesObject[DOCKER_INVENTORY_KIND_ATTRIBUTE];
                    if (
                      typeof recordDockerKind === "string" &&
                      isInventoriedDockerKind(recordDockerKind)
                    ) {
                      try {
                        const parsed: ExtractedDockerInventoryRecord | null =
                          extractDockerInventoryResource({
                            kind: recordDockerKind,
                            logBody: body,
                            lastSeenAt: inventorySeenAt,
                          });
                        if (parsed) {
                          const key: string = dockerHostId.toString();
                          let bucket: Array<ParsedDockerResource> | undefined =
                            dockerInventoryBuffer.get(key);
                          if (!bucket) {
                            bucket = [];
                            dockerInventoryBuffer.set(key, bucket);
                          }
                          bucket.push(parsed.resource);
                        }
                      } catch (invErr) {
                        logger.warn(
                          `Docker inventory parse failed for kind=${recordDockerKind}: ${invErr instanceof Error ? invErr.message : String(invErr)}`,
                        );
                      }
                    }
                  }

                  /*
                   * Podman inventory hook: the agent's snapshot script
                   * emits each container/image/network/volume as a JSON
                   * envelope tagged with `oneuptime.podman.kind`. We
                   * route these into the PodmanResource inventory table
                   * exactly like the K8s flow above.
                   */
                  if (isPodmanInventoryEligible && podmanHostId && body) {
                    const recordPodmanKind: unknown =
                      attributesObject[PODMAN_INVENTORY_KIND_ATTRIBUTE];
                    if (
                      typeof recordPodmanKind === "string" &&
                      isInventoriedPodmanKind(recordPodmanKind)
                    ) {
                      try {
                        const parsed: ExtractedPodmanInventoryRecord | null =
                          extractPodmanInventoryResource({
                            kind: recordPodmanKind,
                            logBody: body,
                            lastSeenAt: inventorySeenAt,
                          });
                        if (parsed) {
                          const key: string = podmanHostId.toString();
                          let bucket: Array<ParsedPodmanResource> | undefined =
                            podmanInventoryBuffer.get(key);
                          if (!bucket) {
                            bucket = [];
                            podmanInventoryBuffer.set(key, bucket);
                          }
                          bucket.push(parsed.resource);
                        }
                      } catch (invErr) {
                        logger.warn(
                          `Podman inventory parse failed for kind=${recordPodmanKind}: ${invErr instanceof Error ? invErr.message : String(invErr)}`,
                        );
                      }
                    }
                  }

                  /*
                   * Docker Swarm inventory hook: the agent's snapshot
                   * poller (running on a manager node) emits each node /
                   * service / task / stack / network / secret / config /
                   * volume as a JSON envelope tagged with
                   * `oneuptime.dockerswarm.kind`. Route these into the
                   * DockerSwarmResource inventory table.
                   */
                  if (
                    isDockerSwarmInventoryEligible &&
                    dockerSwarmClusterId &&
                    body
                  ) {
                    const recordSwarmKind: unknown =
                      attributesObject[DOCKER_SWARM_INVENTORY_KIND_ATTRIBUTE];
                    if (
                      typeof recordSwarmKind === "string" &&
                      isInventoriedDockerSwarmKind(recordSwarmKind)
                    ) {
                      try {
                        const parsed: ExtractedDockerSwarmInventoryRecord | null =
                          extractDockerSwarmInventoryResource({
                            kind: recordSwarmKind,
                            logBody: body,
                            lastSeenAt: inventorySeenAt,
                          });
                        if (parsed) {
                          const key: string = dockerSwarmClusterId.toString();
                          let bucket:
                            | Array<ParsedDockerSwarmResource>
                            | undefined = dockerSwarmInventoryBuffer.get(key);
                          if (!bucket) {
                            bucket = [];
                            dockerSwarmInventoryBuffer.set(key, bucket);
                          }
                          bucket.push(parsed.resource);
                        }
                      } catch (invErr) {
                        logger.warn(
                          `Docker Swarm inventory parse failed for kind=${recordSwarmKind}: ${invErr instanceof Error ? invErr.message : String(invErr)}`,
                        );
                      }
                    }
                  }

                  /*
                   * OTLP/JSON sends trace/span ids as 16/32-char hex,
                   * OTLP/protobuf as base64 — Text.convertOtlpIdToHex
                   * tells them apart so hex ids are never base64-decoded
                   * into garbage (which would also break log↔trace
                   * correlation).
                   */
                  const traceId: string = Text.convertOtlpIdToHex(
                    log["traceId"] as string | undefined,
                  );

                  const spanId: string = Text.convertOtlpIdToHex(
                    log["spanId"] as string | undefined,
                  );

                  /*
                   * The observedTimeUnixNano column keeps the observed time
                   * as it came - an integer string's own digits, exactly,
                   * anything else the float it was read as - whichever time
                   * the record is stored at.
                   */
                  const observedTimeUnixNano: number | string =
                    recordTime.observedTimeUnixNano;

                  const droppedAttributesCount: number =
                    (log["droppedAttributesCount"] as number) || 0;

                  const logFlags: number = (log["flags"] as number) || 0;

                  // The time column: its second and fraction from one read.
                  const logTimestamp: string =
                    OneUptimeDate.toClickhouseDateTime64(
                      timeDate,
                      timeUnixNano,
                    );

                  // The timeUnixNano column, and the exception row's.
                  const timeUnixNanoText: string =
                    this.toUnixNanoText(timeUnixNano);

                  /*
                   * Fast path when the project has no log drop filters: build
                   * the final log row in ONE object literal in exact
                   * byte-for-byte column order instead of constructing an
                   * intermediate logEvaluationRow and spread-copying all 24
                   * properties into a second object. When drop filters exist,
                   * evaluate before generating _id / createdAt / retentionDate
                   * so dropped records never pay for those stamps.
                   */
                  const observedTimeUnixNanoText: string =
                    this.toUnixNanoText(observedTimeUnixNano);
                  const sessionId: string =
                    readSessionIdFromAttributes(attributesObject);

                  let logRow: JSONObject;
                  let retentionDateDb: string;
                  if (loadedDropFilters.length === 0) {
                    if (openStackCloudId && openStackStamp?.event) {
                      this.bufferOpenStackEvent({
                        cloudIdStr: openStackCloudId.toString(),
                        attributes: attributesObject,
                        stamp: openStackStamp,
                        at: timeDate,
                        buffer: openStackEventBuffer,
                      });
                    }

                    const ingestionStamp: IngestionStamp = getIngestionStamp();
                    const retentionDays: number =
                      resolveTelemetryRetentionInDays({
                        pillar: "logs",
                        bucketKey: severityText,
                        serviceConfig: serviceMetadata.serviceRetentionConfig,
                        serviceRetentionInDays:
                          serviceMetadata.serviceRetentionInDays,
                        projectConfig: serviceMetadata.projectRetentionConfig,
                        projectRetentionInDays:
                          serviceMetadata.projectRetentionInDays,
                      });
                    retentionDateDb = getRetentionDateDb(
                      ingestionStamp,
                      retentionDays,
                    );

                    logRow = {
                      _id: ObjectID.generateTimeOrdered().toString(),
                      createdAt: ingestionStamp.db,
                      projectId: projectIdString,
                      primaryEntityId: primaryEntityIdString,
                      primaryEntityType: serviceMetadata.primaryEntityType,
                      entityKeys: resourceEntityKeys,
                      ...resourceScalarEntityKeys,
                      time: logTimestamp,
                      timeUnixNano: timeUnixNanoText,
                      severityNumber: logSeverityNumber,
                      severityText: severityText,
                      attributes: attributesObject,
                      attributeKeys: attributeKeys,
                      traceId: traceId,
                      spanId: spanId,
                      sessionId: sessionId,
                      body: body,
                      observedTimeUnixNano: observedTimeUnixNanoText,
                      droppedAttributesCount: droppedAttributesCount,
                      flags: logFlags,
                      retentionDate: retentionDateDb,
                    };
                  } else {
                    const logEvaluationRow: JSONObject = {
                      projectId: projectIdString,
                      primaryEntityId: primaryEntityIdString,
                      primaryEntityType: serviceMetadata.primaryEntityType,
                      entityKeys: resourceEntityKeys,
                      ...resourceScalarEntityKeys,
                      time: logTimestamp,
                      timeUnixNano: timeUnixNanoText,
                      severityNumber: logSeverityNumber,
                      severityText: severityText,
                      attributes: attributesObject,
                      attributeKeys: attributeKeys,
                      traceId: traceId,
                      spanId: spanId,
                      sessionId: sessionId,
                      body: body,
                      observedTimeUnixNano: observedTimeUnixNanoText,
                      droppedAttributesCount: droppedAttributesCount,
                      flags: logFlags,
                    };

                    // Drop filter check (before pipeline processing)
                    if (
                      LogDropFilterService.shouldDropLog(
                        logEvaluationRow,
                        loadedDropFilters,
                      )
                    ) {
                      budgetMeter?.recordDroppedRows();
                      continue;
                    }

                    if (openStackCloudId && openStackStamp?.event) {
                      this.bufferOpenStackEvent({
                        cloudIdStr: openStackCloudId.toString(),
                        attributes: attributesObject,
                        stamp: openStackStamp,
                        at: timeDate,
                        buffer: openStackEventBuffer,
                      });
                    }

                    const ingestionStamp: IngestionStamp = getIngestionStamp();
                    const retentionDays: number =
                      resolveTelemetryRetentionInDays({
                        pillar: "logs",
                        bucketKey: severityText,
                        serviceConfig: serviceMetadata.serviceRetentionConfig,
                        serviceRetentionInDays:
                          serviceMetadata.serviceRetentionInDays,
                        projectConfig: serviceMetadata.projectRetentionConfig,
                        projectRetentionInDays:
                          serviceMetadata.projectRetentionInDays,
                      });
                    retentionDateDb = getRetentionDateDb(
                      ingestionStamp,
                      retentionDays,
                    );

                    logRow = {
                      _id: ObjectID.generateTimeOrdered().toString(),
                      createdAt: ingestionStamp.db,
                      ...logEvaluationRow,
                      retentionDate: retentionDateDb,
                    };
                  }

                  /*
                   * The record as it arrived, for the exception it may hold
                   * (#10434): an exception is grouped by what it said before
                   * the scrub rules hid anything, as a span's is, and the
                   * rules below change the attributes in place. Only the
                   * map is copied - a rule copies a list or a map it changes
                   * (ScrubNestedValues) - and only for a record that may
                   * hold an exception, as a pipeline can make of any.
                   */
                  const arrivedRow: JSONObject | null =
                    TELEMETRY_LOG_EXCEPTION_EXTRACTION_ENABLED &&
                    loadedScrubRules.length > 0 &&
                    (loadedPipelines.length > 0 ||
                      LogExceptionExtractor.mayHoldException({
                        attributes: logRow["attributes"] as JSONObject,
                        severityNumber: logSeverityNumber,
                      }))
                      ? {
                          ...logRow,
                          attributes: mergeOwnValues<JSONValue>(
                            logRow["attributes"] as JSONObject,
                          ),
                        }
                      : null;

                  // Sensitive data scrubbing
                  if (loadedScrubRules.length > 0) {
                    logRow = LogScrubRuleService.scrubLog(
                      logRow,
                      loadedScrubRules,
                      addressVault,
                      { hashedUsers: userVault },
                    );
                  }

                  // What the rules left of it, before the pipelines.
                  const scrubbedRow: JSONObject = logRow;

                  // Pipeline processing
                  if (loadedPipelines.length > 0) {
                    logRow = LogPipelineService.processLog(
                      logRow,
                      loadedPipelines,
                    );
                  }

                  /*
                   * Detect an exception in this log and roll it into the Issues
                   * view. Runs on the post-scrub/post-pipeline logRow (not the
                   * pre-scrub locals) so scrubbed secrets never reach the
                   * exception columns. A drop-filtered log already `continue`d
                   * above, so it never reaches this point. It is grouped by
                   * the record as it arrived (arrivedRow).
                   */
                  if (TELEMETRY_LOG_EXCEPTION_EXTRACTION_ENABLED) {
                    const exceptionsBefore: number = dbExceptions.length;
                    try {
                      await this.collectExceptionFromLog({
                        logRow,
                        arrivedRow,
                        scrubbedRow,
                        scrubRules: loadedScrubRules,
                        pipelines: loadedPipelines,
                        projectId,
                        primaryEntityId,
                        serviceMetadata,
                        severityNumber: logSeverityNumber,
                        severityText,
                        timeDate,
                        timeUnixNano: timeUnixNanoText,
                        retentionDateDb,
                        dbExceptions,
                        pendingExceptionUpserts,
                      });
                    } catch (exceptionExtractionError) {
                      // Exception extraction must never fail log ingest.
                      logger.warn(
                        `Error extracting exception from log: ${
                          exceptionExtractionError instanceof Error
                            ? exceptionExtractionError.message
                            : String(exceptionExtractionError)
                        }`,
                      );
                    }
                    if (budgetMeter) {
                      for (
                        let idx: number = exceptionsBefore;
                        idx < dbExceptions.length;
                        idx++
                      ) {
                        budgetMeter.recordRow({
                          tableName: AnalyticsTableName.ExceptionInstance,
                          row: dbExceptions[idx]!,
                        });
                      }
                    }
                  }

                  if (heldK8sRecord && kubernetesClusterId) {
                    k8sInventory.holdLogRow({
                      kubernetesClusterId: kubernetesClusterId,
                      record: heldK8sRecord,
                      row: logRow,
                    });
                  } else {
                    dbLogs.push(logRow);
                    budgetMeter?.recordRow({
                      tableName: AnalyticsTableName.Log,
                      row: logRow,
                    });
                  }
                  totalLogsProcessed++;

                  if (dbLogs.length >= TELEMETRY_LOG_FLUSH_BATCH_SIZE) {
                    await this.submitLogsBuffer(dbLogs, pendingAcks);
                  }

                  if (
                    dbExceptions.length >= TELEMETRY_EXCEPTION_FLUSH_BATCH_SIZE
                  ) {
                    await this.submitExceptionsBuffer(
                      dbExceptions,
                      pendingAcks,
                    );
                  }
                } catch (logError) {
                  if (logError instanceof LogStorageFlushError) {
                    throw logError;
                  }
                  logger.error("Error processing individual log record:", {
                    projectId: projectId.toString(),
                  });
                  logger.error(logError, {
                    projectId: projectId.toString(),
                  });
                }
              }
            } catch (scopeError) {
              if (scopeError instanceof LogStorageFlushError) {
                throw scopeError;
              }
              logger.error("Error processing scope log:", {
                projectId: projectId.toString(),
              });
              logger.error(scopeError, {
                projectId: projectId.toString(),
              });
            }
          }
        } catch (resourceError) {
          if (resourceError instanceof LogStorageFlushError) {
            throw resourceError;
          }
          logger.error("Error processing resource log:", {
            projectId: projectId.toString(),
          });
          logger.error(resourceError, {
            projectId: projectId.toString(),
          });
        }
      }

      /*
       * The k8s objects unchanged since their rows were last written in
       * full are only seen again: their rows say so, and their held Log
       * rows go. Every other held row is stored with the rest (#12488).
       * Released before attribution.settle() so stored row bytes include
       * released rows (and suppressed unchanged rows count as dropped).
       */
      if (!k8sInventory.isEmpty()) {
        const releasedRows: Array<JSONObject> =
          await k8sInventory.releaseLogRows({ projectId });

        if (releasedRows.length === 0) {
          budgetMeter?.recordDroppedRows();
        }

        for (const row of releasedRows) {
          dbLogs.push(row);
          budgetMeter?.recordRow({
            tableName: AnalyticsTableName.Log,
            row: row,
          });
        }
      }

      // The batch's attribution, counted in one round trip (#6355, #6386).
      await attribution?.settle();

      await this.submitLogsBuffer(dbLogs, pendingAcks, true);

      /*
       * Submit log-derived exceptions: ClickHouse ExceptionInstance rows plus
       * the batched Postgres TelemetryException summary upsert. The upsert is
       * wrapped so a Postgres failure can't fail the log worker — the
       * ClickHouse rows are the source of truth; a lost upsert only lags the
       * dashboard count for this batch (mirrors the trace path).
       */
      await this.submitExceptionsBuffer(dbExceptions, pendingAcks, true);

      await Promise.all([
        /*
         * Ack-after-flush: wait for every fan-in batch containing this
         * job's rows to durably land in ClickHouse before the job is
         * allowed to succeed. A rejected ack (batch definitively failed
         * after the writer's own retries) fails the job so BullMQ
         * re-processes the payload.
         */
        ...pendingAcks,
        ...(pendingExceptionUpserts.length > 0
          ? [
              ExceptionUtil.saveOrUpdateTelemetryExceptionsBatch(
                pendingExceptionUpserts,
              ).catch((err: Error) => {
                logger.error(
                  "Telemetry exception batch upsert (from logs) failed; dashboard counts may lag this batch.",
                );
                logger.error(err);
              }),
            ]
          : []),
      ]);

      // The logs are stored: their hashed addresses and users go to the vaults, on their own.
      addressVault?.write();
      userVault?.write();

      await this.flushProxmoxNotifications({
        projectId: projectId,
        backupBuffer: proxmoxBackupBuffer,
        notificationTimes: proxmoxNotificationTimes,
      });

      if (holdsOpenStackRecords) {
        await OpenStackLogDefaults.ensureForProject(projectId);
      }

      for (const [cloudIdStr, entry] of openStackEventBuffer.entries()) {
        await OpenStackEventRecorder.record({
          projectId: projectId,
          cloudId: new ObjectID(cloudIdStr),
          entry: entry,
        });
      }

      /*
       * Write the k8s inventory, cluster by cluster: the objects, then
       * what was deleted, then the containers of the pods - after their
       * pods, so the cleanup worker's foreign-key-style invariant ("a
       * container row's parent Pod row exists") holds at any moment.
       * Failures must not affect log ingest; they're logged and swallowed.
       */
      if (!k8sInventory.isEmpty()) {
        await k8sInventory.flush({
          projectId,
          write: (
            clusterIdStr: string,
            write: (kubernetesClusterId: ObjectID) => Promise<void>,
          ): Promise<string> => {
            return this.writeForDiscoveredResource({
              kind: DiscoveredResourceKinds.KubernetesCluster,
              id: clusterIdStr,
              write,
            });
          },
        });
      }

      if (dockerInventoryBuffer.size > 0) {
        for (const [hostIdStr, resources] of dockerInventoryBuffer.entries()) {
          if (resources.length === 0) {
            continue;
          }
          try {
            await this.writeForDiscoveredResource({
              kind: DiscoveredResourceKinds.DockerHost,
              id: hostIdStr,
              write: async (dockerHostId: ObjectID): Promise<void> => {
                await DockerResourceService.bulkUpsert({
                  projectId,
                  dockerHostId,
                  resources,
                });
              },
            });
          } catch (invErr) {
            logger.error(
              `Error upserting DockerResource inventory for host ${hostIdStr}: ${invErr instanceof Error ? invErr.message : String(invErr)}`,
            );
          }
        }
      }

      if (podmanInventoryBuffer.size > 0) {
        for (const [hostIdStr, resources] of podmanInventoryBuffer.entries()) {
          if (resources.length === 0) {
            continue;
          }
          try {
            await this.writeForDiscoveredResource({
              kind: DiscoveredResourceKinds.PodmanHost,
              id: hostIdStr,
              write: async (podmanHostId: ObjectID): Promise<void> => {
                await PodmanResourceService.bulkUpsert({
                  projectId,
                  podmanHostId,
                  resources,
                });
              },
            });
          } catch (invErr) {
            logger.error(
              `Error upserting PodmanResource inventory for host ${hostIdStr}: ${invErr instanceof Error ? invErr.message : String(invErr)}`,
            );
          }
        }
      }

      if (dockerSwarmInventoryBuffer.size > 0) {
        for (const [
          clusterIdStr,
          resources,
        ] of dockerSwarmInventoryBuffer.entries()) {
          if (resources.length === 0) {
            continue;
          }
          try {
            // The id the rest of this flush writes against.
            const liveIdStr: string = await this.writeForDiscoveredResource({
              kind: DiscoveredResourceKinds.DockerSwarmCluster,
              id: clusterIdStr,
              write: async (dockerSwarmClusterId: ObjectID): Promise<void> => {
                await DockerSwarmResourceService.bulkUpsert({
                  projectId,
                  dockerSwarmClusterId,
                  resources,
                });
              },
            });

            /*
             * Derive the cluster snapshot counts from the kinds present
             * in this batch only — never zero a count for a kind the
             * batch did not carry (the snapshot poller emits all kinds
             * together, so a steady-state batch is complete).
             */
            const sawKind: Set<string> = new Set(
              resources.map((r: ParsedDockerSwarmResource) => {
                return r.kind;
              }),
            );
            const countOf: (k: string) => number = (k: string): number => {
              return resources.filter((r: ParsedDockerSwarmResource) => {
                return r.kind === k;
              }).length;
            };
            const extras: {
              nodeCount?: number;
              readyNodeCount?: number;
              managerNodeCount?: number;
              serviceCount?: number;
              taskCount?: number;
              runningTaskCount?: number;
              stackCount?: number;
              networkCount?: number;
            } = {};
            if (sawKind.has("Node")) {
              extras.nodeCount = countOf("Node");
              extras.readyNodeCount = resources.filter(
                (r: ParsedDockerSwarmResource) => {
                  return r.kind === "Node" && r.isReady === true;
                },
              ).length;
              extras.managerNodeCount = resources.filter(
                (r: ParsedDockerSwarmResource) => {
                  return r.kind === "Node" && r.role === "manager";
                },
              ).length;
            }
            if (sawKind.has("Service")) {
              extras.serviceCount = countOf("Service");
            }
            if (sawKind.has("Task")) {
              extras.taskCount = countOf("Task");
              extras.runningTaskCount = resources.filter(
                (r: ParsedDockerSwarmResource) => {
                  return r.kind === "Task" && r.isReady === true;
                },
              ).length;
            }
            if (sawKind.has("Stack")) {
              extras.stackCount = countOf("Stack");
            }
            if (sawKind.has("Network")) {
              extras.networkCount = countOf("Network");
            }
            await DockerSwarmClusterService.updateLastSeen(
              new ObjectID(liveIdStr),
              extras,
            );
          } catch (invErr) {
            logger.error(
              `Error upserting DockerSwarmResource inventory for cluster ${clusterIdStr}: ${invErr instanceof Error ? invErr.message : String(invErr)}`,
            );
          }
        }
      }

      if (totalLogsProcessed === 0) {
        logger.warn("No valid logs were processed from the request");
        return;
      }

      try {
        AppMetrics.getIngestRecordsCounter().add(totalLogsProcessed, {
          "telemetry.signal": "logs",
        });
        SpanUtil.addAttributesToCurrentSpan({
          "telemetry.records": totalLogsProcessed,
        });
      } catch {
        // Ignore self-observability errors.
      }

      logger.debug(
        `Successfully processed ${totalLogsProcessed} logs for project: ${(req as TelemetryRequest).projectId}`,
      );

      try {
        dbLogs.length = 0;
        dbExceptions.length = 0;
        pendingExceptionUpserts.length = 0;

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
       * thrown mid-processing (log parse failure, lost body, ...) must
       * not leave still-pending ack promises to reject unobserved later.
       * The original error stays the one reported to BullMQ.
       */
      await Promise.allSettled(pendingAcks);

      // Logged where its scrub rules failed to load, once a minute (#12550).
      if (!isScrubRulesUnreadable(error)) {
        logger.error("Critical error in processLogsAsync:");
        logger.error(error);
      }
      throw error;
    }
  }

  /*
   * Build the ClickHouse ExceptionInstance row and the Postgres
   * TelemetryException upsert payload for an exception detected in a single log
   * record, and push them onto the batch buffers. Mirrors
   * OtelTracesIngestService.buildExceptionRow / its pendingExceptionUpserts
   * push, with log-appropriate values: no span backing (spanStatusCode Unset,
   * spanName ""), escaped left null unless the log carried exception.escaped,
   * the log's own traceId/spanId/sessionId preserved when correlated, and the
   * log retention policy (pillar "logs") reused from the caller.
   */
  private static async collectExceptionFromLog(data: {
    logRow: JSONObject;
    /*
     * The record as it arrived, before the scrub rules (#10434): null when
     * no rule ran, or the record could hold no exception.
     */
    arrivedRow: JSONObject | null;
    // What the scrub rules left of it, before the pipelines.
    scrubbedRow: JSONObject;
    // The project's scrub rules, as they ran over it.
    scrubRules?: Array<CompiledScrubRule<LogScrubRule>> | undefined;
    pipelines: Array<LoadedPipeline>;
    projectId: ObjectID;
    primaryEntityId: ObjectID;
    serviceMetadata: TelemetryServiceMetadata;
    severityNumber: number;
    severityText: LogSeverity;
    timeDate: Date;
    // The log row's timeUnixNano column, as written.
    timeUnixNano: string;
    /** Already-formatted ClickHouse DateTime string of the log row's retention date. */
    retentionDateDb: string;
    dbExceptions: Array<JSONObject>;
    pendingExceptionUpserts: Array<TelemetryExceptionPayload>;
  }): Promise<void> {
    const finalBody: string = (data.logRow["body"] as string) || "";
    const finalAttributes: JSONObject =
      (data.logRow["attributes"] as JSONObject) || {};
    const traceId: string = (data.logRow["traceId"] as string) || "";
    const spanId: string = (data.logRow["spanId"] as string) || "";
    /*
     * Taken off the POST-scrub, post-pipeline logRow rather than
     * recomputed from the attributes, so the exception row and the log
     * row can never disagree about which session this was. It has to be
     * carried explicitly because exceptionAttributes below is a hardcoded
     * two-key map that deliberately discards the log's attribute bag,
     * which is where session.id would otherwise live.
     */
    const sessionId: string = (data.logRow["sessionId"] as string) || "";

    let extracted: ExtractedLogException | null =
      LogExceptionExtractor.extractFromLogRecord({
        body: finalBody,
        attributes: finalAttributes,
        severityNumber: data.severityNumber,
        hasTraceAndSpan: Boolean(traceId) && Boolean(spanId),
      });

    if (!extracted) {
      return;
    }

    /*
     * The exception as it arrived (#10434): what it is grouped by, as a
     * span's is. Read off the record as it was before the scrub rules,
     * through the same pipelines - which can name an exception's parts from
     * other attributes - and the same way, so it is what would be stored
     * had no rule hidden anything. A record the rules changed nothing in is
     * read once. None found in it as it arrived, it is grouped by what was
     * found, as before.
     */
    let arrived: ExtractedLogException = extracted;
    /*
     * What the rules left of it before #11030, when that differs from what
     * they leave now: an exception found in a log before #10434 is found by
     * it (ExceptionUtil.fingerprintsOfEarlierStoredText).
     */
    let storedByEarlierRules: ExtractedLogException | null = null;

    if (
      data.arrivedRow &&
      OtelLogsIngestService.scrubChangedRecord(
        data.arrivedRow,
        data.scrubbedRow,
      )
    ) {
      // Not for a crash, whose frames are named below.
      storedByEarlierRules = getMobileAppFaultKind(finalAttributes)
        ? null
        : OtelLogsIngestService.storedByEarlierRules({
            arrivedRow: data.arrivedRow,
            scrubRules: data.scrubRules || [],
            pipelines: data.pipelines,
            severityNumber: data.severityNumber,
            stored: extracted,
          });

      const arrivedRow: JSONObject =
        data.pipelines.length > 0
          ? LogPipelineService.processLog(data.arrivedRow, data.pipelines)
          : data.arrivedRow;

      arrived =
        LogExceptionExtractor.extractFromLogRecord({
          body: (arrivedRow["body"] as string) || "",
          attributes: (arrivedRow["attributes"] as JSONObject) || {},
          severityNumber: data.severityNumber,
          hasTraceAndSpan:
            Boolean(arrivedRow["traceId"]) && Boolean(arrivedRow["spanId"]),
        }) || extracted;
    }

    const faultKind: MobileAppFaultKind | null =
      getMobileAppFaultKind(finalAttributes);

    /*
     * An iOS app's crash or hang (#9922): each frame whose binary has an
     * uploaded dSYM named by its function before it is grouped, so it reads
     * "CartViewController.checkout()" and groups by function across
     * releases. A stack no dSYM resolves is kept as it was sent. The stack
     * it arrived with is named too, once more only when a rule changed it.
     */
    if (faultKind) {
      const found: ExtractedLogException = extracted;

      extracted = await OtelLogsIngestService.symbolicated({
        projectId: data.projectId,
        exception: found,
      });

      if (arrived === found) {
        arrived = extracted;
      } else if (arrived.stackTrace === found.stackTrace) {
        arrived = {
          ...arrived,
          stackTrace: extracted.stackTrace,
          parsedFrames: extracted.parsedFrames,
        };
      } else {
        arrived = await OtelLogsIngestService.symbolicated({
          projectId: data.projectId,
          exception: arrived,
        });
      }
    }

    /*
     * Grouped by the exception as it arrived, stored as the rules left it
     * (ExceptionUtil.getOccurrenceFingerprints). Before #10434 an exception
     * found in a log was grouped by what the rules left: one a rule split
     * that way keeps the occurrences it has had since.
     */
    const fingerprints: OccurrenceFingerprints =
      ExceptionUtil.getOccurrenceFingerprints({
        projectId: data.projectId,
        primaryEntityId: data.primaryEntityId,
        arrived: {
          message: arrived.message,
          stackTrace: arrived.stackTrace,
          exceptionType: arrived.exceptionType,
        },
        stored: {
          message: extracted.message,
          stackTrace: extracted.stackTrace,
          exceptionType: extracted.exceptionType,
        },
        findsGroupsOfStoredText: true,
        ...(storedByEarlierRules
          ? {
              storedByEarlierRules: {
                message: storedByEarlierRules.message,
                stackTrace: storedByEarlierRules.stackTrace,
                exceptionType: storedByEarlierRules.exceptionType,
              },
            }
          : {}),
      });

    const release: string =
      (finalAttributes["resource.service.version"] as string) || "";
    const environment: string = readDeploymentEnvironment(finalAttributes, {
      prefix: "resource.",
    });

    const ingestionTimestamp: string = getIngestionStamp().db;
    const exceptionAttributes: JSONObject = {
      /*
       * Found in a log record: billed with Logs, beside the record it was
       * found in (ExceptionSource, issue #6590).
       */
      [EXCEPTION_SOURCE_ATTRIBUTE]: ExceptionSource.Log,
      "log.severityText": String(data.severityText),
    };

    /*
     * A mobile app's crash, ANR or hang keeps the event it was reported as
     * (`app.crash`, `device.anr`, `metrickit.diagnostic.hang`), so an
     * occurrence says which it was - a crash's own exception type does not.
     * An iOS hang keeps how long it lasted too, which its message, the
     * same for every hang so that they group, leaves out.
     */
    if (faultKind) {
      exceptionAttributes[LogEventNameAttributeKey] =
        getMobileAppFaultEventName(finalAttributes) || "";

      const hangDuration: unknown =
        finalAttributes[METRICKIT_HANG_DURATION_ATTRIBUTE];

      if (
        faultKind === MobileAppFaultKind.Hang &&
        (typeof hangDuration === "number" || typeof hangDuration === "string")
      ) {
        exceptionAttributes[METRICKIT_HANG_DURATION_ATTRIBUTE] =
          String(hangDuration);
      }
    }

    const occurrenceId: string = ObjectID.generateTimeOrdered().toString();

    /*
     * One iOS crash, two reports (#9923): KSCrash's and MetricKit's of the
     * same crash on the same install (AppleCrashMatch). The second is kept,
     * under the first one's exception, as evidence of the same crash -
     * named as a repeat of it - and counted nowhere: the counts read only
     * occurrences that repeat none, and its exception is not counted again.
     */
    let repeats: RegisteredAppleCrash | null = null;

    if (faultKind === MobileAppFaultKind.Crash) {
      const signature: AppleCrashSignature | null =
        AppleCrashRegister.buildSignature({
          attributes: finalAttributes,
          stackTrace: extracted.stackTrace,
          exceptionType: extracted.exceptionType,
          time: data.timeDate,
        });

      if (signature) {
        exceptionAttributes[APPLE_CRASH_REPORTER_ATTRIBUTE] =
          signature.reporter;

        repeats = await AppleCrashRegister.pairOrRecord({
          projectId: data.projectId,
          primaryEntityId: data.primaryEntityId,
          signature,
          occurrence: {
            id: occurrenceId,
            fingerprint: fingerprints.fingerprint,
            fingerprintV2: fingerprints.fingerprintV2,
            fingerprintCandidates: fingerprints.fingerprintCandidates,
          },
        });

        if (repeats) {
          exceptionAttributes[APPLE_CRASH_DUPLICATE_OF_ATTRIBUTE] =
            repeats.occurrenceId;
        }
      }
    }

    /*
     * And the install it happened on, from the log's resource (#9716): a
     * mobile app's crash-free installs counts the installs of its crashes
     * as it counts their sessions.
     */
    const rowAttributes: JSONObject = withAppInstallationId({
      attributes: exceptionAttributes,
      from: finalAttributes,
    });

    data.dbExceptions.push({
      _id: occurrenceId,
      createdAt: ingestionTimestamp,
      projectId: data.projectId.toString(),
      primaryEntityId: data.primaryEntityId.toString(),
      primaryEntityType: data.serviceMetadata.primaryEntityType,
      entityKeys: data.serviceMetadata.entityKeys || [],
      ...getScalarEntityKeyColumns(data.serviceMetadata),
      time: OneUptimeDate.toClickhouseDateTime(data.timeDate),
      timeUnixNano: data.timeUnixNano,
      exceptionType: extracted.exceptionType || "",
      stackTrace: extracted.stackTrace || "",
      message: extracted.message || "",
      spanStatusCode: Number(SpanStatus.Unset),
      escaped: extracted.escaped === null ? null : Boolean(extracted.escaped),
      traceId: traceId,
      spanId: spanId,
      sessionId: sessionId,
      /*
       * The user the log record names (Common/Utils/Exceptions/
       * ExceptionUserId): its own attributes, then its resource's, as stored
       * after the scrub rules and pipelines. Read here because the row's
       * attribute bag below deliberately keeps none of the log's.
       */
      userId: readExceptionUserId([finalAttributes]),
      // A repeat is filed under the exception its first report is.
      fingerprint: repeats ? repeats.fingerprint : fingerprints.fingerprint,
      fingerprintV2: repeats
        ? repeats.fingerprintV2
        : fingerprints.fingerprintV2,
      ...(repeats
        ? repeats.fingerprintCandidates
          ? { fingerprintCandidates: repeats.fingerprintCandidates }
          : {}
        : { fingerprintCandidates: fingerprints.fingerprintCandidates }),
      // The first report of a crash moves its exception, never a repeat.
      ...(!repeats && fingerprints.fingerprintRekeys
        ? { fingerprintRekeys: fingerprints.fingerprintRekeys }
        : {}),
      duplicateOf: repeats ? repeats.occurrenceId : "",
      spanName: "",
      release: release,
      environment: environment,
      parsedFrames: extracted.parsedFrames || "[]",
      attributes: rowAttributes,
      attributeKeys: TelemetryUtil.getAttributeKeys(rowAttributes),
      retentionDate: data.retentionDateDb,
    });

    // A repeat is the same crash: its exception is not seen again.
    if (repeats) {
      return;
    }

    data.pendingExceptionUpserts.push({
      fingerprint: fingerprints.fingerprint,
      fingerprintV2: fingerprints.fingerprintV2,
      fingerprintCandidates: fingerprints.fingerprintCandidates,
      ...(fingerprints.fingerprintRekeys
        ? { fingerprintRekeys: fingerprints.fingerprintRekeys }
        : {}),
      // A pair a rule split before #10434 is recorded from it (#10618).
      ...(fingerprints.fingerprintsOfStoredText
        ? { fingerprintsOfStoredText: fingerprints.fingerprintsOfStoredText }
        : {}),
      projectId: data.projectId,
      primaryEntityId: data.primaryEntityId,
      primaryEntityType: data.serviceMetadata.primaryEntityType,
      /*
       * Log-derived exceptions only carry the unhandled flag when the
       * log explicitly set exception.escaped=true — a body-scan
       * extraction (escaped null) must not mark the group unhandled.
       */
      unhandled: extracted.escaped === true,
      // The log record's own time: the group's first and last seen.
      occurredAt: data.timeDate,
      ...(extracted.exceptionType
        ? { exceptionType: extracted.exceptionType }
        : {}),
      ...(extracted.message ? { message: extracted.message } : {}),
      ...(extracted.stackTrace ? { stackTrace: extracted.stackTrace } : {}),
      ...(release ? { release: release } : {}),
      ...(environment ? { environment: environment } : {}),
    });
  }

  /*
   * Whether the scrub rules changed a record: its body, or any of its
   * attributes. A rule writes a new value in place of each one it changes,
   * and copies a list or a map it changes (ScrubNestedValues), so an
   * attribute it left alone is the very value that arrived.
   */
  /*
   * THE EXCEPTION AS THE RULES LEFT IT BEFORE #11030.
   *
   * Since #11030 a Phone Number or SSN rule hides what Data Security finds
   * - an international number, a Social Security number set apart by dots,
   * one in another script's digits - beside its own pattern's matches.
   * Before #10434 an exception found in a log was grouped by what the rules
   * left of it, and it is still found by that: read here as the rules left
   * it then (withOwnPhoneAndSsnPatterns), from the record as it arrived,
   * through the same pipelines and the same way, so an occurrence still
   * finds it. Counted nowhere and told to no vault: only read. Null when the
   * project has no Phone Number or SSN rule, or the rules leave the
   * exception as they do now (`stored`).
   */
  private static storedByEarlierRules(data: {
    arrivedRow: JSONObject;
    scrubRules: Array<CompiledScrubRule<LogScrubRule>>;
    pipelines: Array<LoadedPipeline>;
    severityNumber: number;
    stored: ExtractedLogException;
  }): ExtractedLogException | null {
    const earlierRules: Array<CompiledScrubRule<LogScrubRule>> | null =
      withOwnPhoneAndSsnPatterns(data.scrubRules);

    if (!earlierRules) {
      return null;
    }

    // Its own copy: a rule changes the attributes in place.
    const scrubbed: JSONObject = LogScrubRuleService.scrubLog(
      {
        ...data.arrivedRow,
        attributes: mergeOwnValues<JSONValue>(
          (data.arrivedRow["attributes"] as JSONObject) || {},
        ),
      },
      earlierRules,
      null,
      { countValues: false },
    );
    const row: JSONObject =
      data.pipelines.length > 0
        ? LogPipelineService.processLog(scrubbed, data.pipelines)
        : scrubbed;
    const earlier: ExtractedLogException | null =
      LogExceptionExtractor.extractFromLogRecord({
        body: (row["body"] as string) || "",
        attributes: (row["attributes"] as JSONObject) || {},
        severityNumber: data.severityNumber,
        hasTraceAndSpan: Boolean(row["traceId"]) && Boolean(row["spanId"]),
      });

    if (
      !earlier ||
      ((earlier.message || "") === (data.stored.message || "") &&
        (earlier.stackTrace || "") === (data.stored.stackTrace || "") &&
        (earlier.exceptionType || "") === (data.stored.exceptionType || ""))
    ) {
      return null;
    }

    return earlier;
  }

  private static scrubChangedRecord(
    arrived: JSONObject,
    scrubbed: JSONObject,
  ): boolean {
    if (arrived["body"] !== scrubbed["body"]) {
      return true;
    }

    const arrivedAttributes: JSONObject =
      (arrived["attributes"] as JSONObject) || {};
    const scrubbedAttributes: JSONObject =
      (scrubbed["attributes"] as JSONObject) || {};
    const keys: Array<string> = Object.keys(arrivedAttributes);

    if (keys.length !== Object.keys(scrubbedAttributes).length) {
      return true;
    }

    for (const key of keys) {
      if (arrivedAttributes[key] !== scrubbedAttributes[key]) {
        return true;
      }
    }

    return false;
  }

  /*
   * An iOS app's crash or hang with its stack trace named by its dSYMs
   * (AppleSymbolication, #9922); as it was when none resolves it.
   */
  private static async symbolicated(data: {
    projectId: ObjectID;
    exception: ExtractedLogException;
  }): Promise<ExtractedLogException> {
    if (!data.exception.stackTrace) {
      return data.exception;
    }

    const symbolicated: string | null =
      await AppleSymbolication.symbolicateStackTrace({
        projectId: data.projectId,
        stackTrace: data.exception.stackTrace,
      });

    return symbolicated
      ? LogExceptionExtractor.withStackTrace(data.exception, symbolicated)
      : data.exception;
  }

  /*
   * A nanosecond column's text: the digits of an exact read
   * (OneUptimeDate.readExactUnixNano) as they are, and a float as it was
   * always written.
   */
  private static toUnixNanoText(unixNano: number | string): string {
    return typeof unixNano === "string"
      ? unixNano
      : Math.trunc(unixNano).toString();
  }

  /*
   * OTLP/JSON encodes a log's SeverityNumber as an integer, but protobuf
   * bodies reach us through protobufjs `.toJSON()`, and gRPC requests through
   * @grpc/proto-loader (enums: String), as the enum NAME. Any of the 25 can
   * arrive — the Collector's syslog parser, for one, maps crit to
   * SEVERITY_NUMBER_ERROR2 and notice to SEVERITY_NUMBER_INFO2 — and only the
   * six unsuffixed names used to be mapped; the rest were parseInt()'d into
   * NaN (GH#3978): stored as "Unspecified" with a NaN number, and waved
   * through the exception extractor's ERROR gate.
   *
   * Always returns an integer in 0..24. Anything else — an unknown name, a
   * value past FATAL4 (decoders pass an unknown enum value on as its number),
   * a fraction, a negative — is UNSPECIFIED (0), so the stored number never
   * disagrees with the severityText getSeverityText derives from it.
   */
  public static normalizeSeverityNumber(severityNumber: unknown): number {
    let parsed: number | undefined = undefined;

    if (typeof severityNumber === "number") {
      parsed = severityNumber;
    } else if (typeof severityNumber === "string") {
      parsed =
        SEVERITY_NUMBER_BY_OTLP_NAME.get(severityNumber) ??
        (NUMERIC_SEVERITY_STRING.test(severityNumber)
          ? Number(severityNumber)
          : undefined);
    }

    if (
      parsed === undefined ||
      !Number.isInteger(parsed) ||
      parsed < 0 ||
      parsed > MAX_OTLP_SEVERITY_NUMBER
    ) {
      return 0;
    }

    return parsed;
  }

  /*
   * The SeverityNumber a log record's severityText names, for a record that
   * sets no number (issue #8248): the spec's short names and their numbered
   * steps, and the spellings other logging systems write, in any case and
   * with spaces around them - the one table Fluent ingest and the severity
   * remapper read too (LOG_SEVERITY_NUMBER_BY_TEXT, issue #8425). Anything
   * else - text that names no severity, or a value that is not text - is
   * UNSPECIFIED (0), as a record with neither field is: a severity is never
   * guessed from a word that does not name one.
   */
  public static severityNumberFromText(severityText: unknown): number {
    return logSeverityNumberFromText(severityText);
  }

  /*
   * Reads the Kubernetes Event out of a k8sobjects Event record's body and
   * stamps what it says onto the record's attributes (KubernetesEvent.ts
   * says which, and why). Returns the severity the record is stored with -
   * a Warning raised to WARN, never lowered - and, for a record that came
   * without a time of its own, when the Event last happened. Null, with the
   * attributes untouched, for a body that is not an Event.
   *
   * The Event's own attributes are written over whatever the record carried
   * under the same keys: they are read from the Event the record IS, so a
   * stale value (a namespace the collector stamped from elsewhere) never
   * wins over it.
   */
  /*
   * Remembers what one Proxmox VE notification record says for the flush:
   * the newest notification time per cluster, and each guest of a backup
   * job with the job's time (the notification is sent when the job ends).
   * A guest the job never got to is a failure: no backup was made.
   */
  public static bufferProxmoxNotification(data: {
    clusterIdStr: string;
    stamp: ProxmoxNotificationStamp;
    at: Date;
    backupBuffer: Map<string, Array<ProxmoxGuestBackupResult>>;
    notificationTimes: Map<string, Date>;
  }): void {
    if (isNaN(data.at.getTime())) {
      return;
    }

    const newest: Date | undefined = data.notificationTimes.get(
      data.clusterIdStr,
    );
    if (!newest || data.at > newest) {
      data.notificationTimes.set(data.clusterIdStr, data.at);
    }

    if (data.stamp.backupResults.length === 0) {
      return;
    }

    const results: Array<ProxmoxGuestBackupResult> =
      data.backupBuffer.get(data.clusterIdStr) || [];
    const guests: Array<ProxmoxBackupGuestResult> = data.stamp.backupResults;
    for (const guest of guests) {
      results.push({
        vmid: guest.vmid,
        status: guest.status,
        finishedAt: data.at,
        bytes: guest.bytes,
        durationSeconds: guest.durationSeconds,
      });
    }
    data.backupBuffer.set(data.clusterIdStr, results);
  }

  /*
   * Remembers what one OpenStack notification says for the flush, with the time it
   * says it happened. Only for a record the drop filters kept: a routine notification
   * a project chose to keep is still routine, and OpenStackEventRecorder knows that.
   */
  public static bufferOpenStackEvent(data: {
    cloudIdStr: string;
    attributes: Dictionary<AttributeType | Array<AttributeType>>;
    stamp: OpenStackLogStamp;
    at: Date;
    buffer: Map<string, OpenStackEventBufferEntry>;
  }): void {
    const event: OpenStackLogStamp["event"] = data.stamp.event;

    if (!event || isNaN(data.at.getTime())) {
      return;
    }

    const readText: (key: string) => string = (key: string): string => {
      const value: unknown = data.attributes[key];
      return typeof value === "string" ? value : "";
    };

    let entry: OpenStackEventBufferEntry | undefined = data.buffer.get(
      data.cloudIdStr,
    );

    if (!entry) {
      entry = {
        cloudName: readText("resource.openstack.cloud.name"),
        events: [],
      };
      data.buffer.set(data.cloudIdStr, entry);
    }

    entry.events.push({
      event: event,
      time: event.time || data.at,
      region: readText("resource.openstack.region.name"),
      service: readText("openstack.service"),
      host: readText("openstack.host"),
    });
  }

  /*
   * Writes the batch's Proxmox VE notifications to Postgres: each guest's
   * last backup, and when the cluster last sent a notification. Like every
   * inventory write on this path, a failure is logged and never fails the
   * batch: the logs are already stored.
   */
  public static async flushProxmoxNotifications(data: {
    projectId: ObjectID;
    backupBuffer: Map<string, Array<ProxmoxGuestBackupResult>>;
    notificationTimes: Map<string, Date>;
  }): Promise<void> {
    for (const [clusterIdStr, results] of data.backupBuffer.entries()) {
      try {
        await ProxmoxResourceService.recordBackupResults({
          projectId: data.projectId,
          proxmoxClusterId: new ObjectID(clusterIdStr),
          results: results,
        });
      } catch (err) {
        logger.error(
          `Error recording Proxmox backup results for cluster ${clusterIdStr}: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }

    for (const [clusterIdStr, receivedAt] of data.notificationTimes.entries()) {
      try {
        await ProxmoxClusterService.recordNotificationReceived({
          proxmoxClusterId: new ObjectID(clusterIdStr),
          receivedAt: receivedAt,
        });
      } catch (err) {
        logger.error(
          `Error recording a Proxmox notification for cluster ${clusterIdStr}: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }
  }

  public static stampKubernetesEvent(data: {
    attributes: Dictionary<AttributeType | Array<AttributeType>>;
    body: string;
    severityNumber: number;
    hasRecordTime: boolean;
    now?: Date | undefined;
  }): KubernetesEventLogStamp | null {
    const kubernetesEvent: ParsedKubernetesEvent | null =
      parseKubernetesEventFromLogBody(data.body);

    if (!kubernetesEvent) {
      return null;
    }

    Object.assign(
      data.attributes,
      getKubernetesEventLogAttributes(kubernetesEvent),
    );

    return {
      severityNumber: getKubernetesEventSeverityNumber({
        eventType: kubernetesEvent.type,
        severityNumber: data.severityNumber,
      }),
      time: data.hasRecordTime
        ? null
        : getKubernetesEventLogTime({
            event: kubernetesEvent,
            now: data.now || OneUptimeDate.getCurrentDate(),
          }),
    };
  }

  /*
   * Stamps a pulled ClusterOperator's or ClusterVersion's record with its
   * state, conditions and versions (getOpenShiftStatusLogAttributes),
   * written over whatever the record carried under the same keys, as
   * stampKubernetesEvent does: they are read from the object the record IS.
   * True when anything was stamped; a body that does not parse leaves the
   * attributes untouched.
   */
  public static stampOpenShiftStatus(data: {
    attributes: Dictionary<AttributeType | Array<AttributeType>>;
    body: string;
  }): boolean {
    const stamped: Record<string, string> = getOpenShiftStatusLogAttributes({
      attributes: data.attributes as Record<string, unknown>,
      objectKvList: extractObjectFromLogBody(data.body),
    });

    if (Object.keys(stamped).length === 0) {
      return false;
    }

    Object.assign(data.attributes, stamped);
    return true;
  }

  private static getSeverityText(severityNumber: number): LogSeverity {
    return logSeverityFromNumber(severityNumber);
  }
}
