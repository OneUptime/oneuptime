import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import SpanUtil from "Common/Server/Utils/Telemetry/SpanUtil";
import { TelemetryBatch } from "Common/Server/Utils/PatternWorkScope";
import {
  ScalarEntityKeys,
  TelemetryServiceMetadata,
  getScalarEntityKeyColumns,
} from "Common/Server/Services/OpenTelemetryIngestService";
import { ResourceEntityRef } from "Common/Server/Utils/Telemetry/TelemetryEntity";
import { EventLoopBudget } from "Common/Server/Utils/EventLoop";
import OtelPayloadDecoder from "../Utils/OtelPayloadDecoder";
import { normalizeObiReceivingSideMessagingSpanKind } from "../Utils/ObiReceivingSideMessagingSpan";
import {
  collectObiNodeInspectorRequestSpans,
  isObiNodeInspectorSpan,
} from "../Utils/ObiNodeInspectorSpan";
import {
  ObiStoredSpan,
  applyObiSpanSemantics,
} from "../Utils/ObiSpanSemantics";
import OneUptimeDate, { ExactUnixNano } from "Common/Types/Date";
import { readDeploymentEnvironment } from "Common/Utils/Telemetry/DeploymentEnvironment";
import { readSessionIdFromAttributes } from "Common/Utils/Telemetry/CorrelationIdAttributes";
import { resolveTelemetryRetentionInDays } from "Common/Types/Telemetry/TelemetryRetentionConfig";
import {
  IngestionStamp,
  getIngestionStamp,
  getRetentionDateDb,
} from "Common/Server/Utils/Telemetry/IngestionTimestamp";
import ActiveTelemetryProjects from "Common/Server/Utils/Telemetry/ActiveTelemetryProjects";
import AnalyticsTableName from "Common/Types/AnalyticsDatabase/AnalyticsTableName";
import TelemetryUsageIngestTracker from "Common/Server/Utils/TelemetryUsage/TelemetryUsageIngestTracker";
import TelemetryIngestionBudgetBatchMeter from "Common/Server/Utils/Telemetry/TelemetryIngestionBudgetBatchMeter";
import BadRequestException from "Common/Types/Exception/BadRequestException";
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
import TelemetryUtil, {
  AttributeType,
} from "Common/Server/Utils/Telemetry/Telemetry";
import { copyOwnValues, mergeOwnValues } from "Common/Utils/LookupTable";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import {
  SpanEventType,
  SpanKind,
  SpanStatus,
} from "Common/Models/AnalyticsModels/Span";
import { isNonActionableErrorClass } from "Common/Types/Telemetry/ErrorClass";
import ExceptionUtil, {
  OccurrenceFingerprints,
  TelemetryExceptionPayload,
} from "../Utils/Exception";
import StackTraceParser, {
  ParsedStackTrace,
} from "Common/Server/Utils/Telemetry/StackTraceParser";
import logger, {
  getLogAttributesFromRequest,
  type RequestLike,
} from "Common/Server/Utils/Logger";
import SpanService from "Common/Server/Services/SpanService";
import LlmSpanUtil, {
  LlmSpanFields,
} from "Common/Server/Utils/Telemetry/LlmSpan";
import ExceptionInstanceService from "Common/Server/Services/ExceptionInstanceService";
import CaptureSpan from "Common/Server/Utils/Telemetry/CaptureSpan";
import Text from "Common/Types/Text";
import {
  ParsedSessionTraceState,
  SessionTraceState,
  parseSessionTraceState,
} from "Common/Utils/Rum/SessionTraceState";
import TracesQueueService from "./Queue/TracesQueueService";
import OtelIngestBaseService from "./OtelIngestBaseService";
import DatabaseCallEntityKeyResolver, {
  DatabaseCallerSource,
} from "./DatabaseCallEntityKeys";
import MessagingEntityKeyResolver from "./MessagingEntityKeys";
import OpenStackTraceEntityKeyResolver from "./OpenStackTraceEntityKeys";
import {
  OpenStackDriverService,
  OpenStackDriverSpan,
  isOSProfilerDriverScope,
  isOpenStackNativeScope,
  normalizeOSProfilerResourceInPlace,
  readOpenStackNativeSpanInPlace,
  readOSProfilerSpanInPlace,
} from "Common/Utils/OpenStack/OpenStackTraces";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import TraceDropFilterService, {
  LoadedTraceDropFilter,
} from "./TraceDropFilterService";
import TraceScrubRuleService, {
  ExceptionContent,
} from "./TraceScrubRuleService";
import TracePipelineService, {
  LoadedTracePipeline,
} from "./TracePipelineService";
import LlmModelPriceService from "./LlmModelPriceService";
import { loadProjectConfigOrNone } from "../Utils/ProjectConfigLoad";
import { isScrubRulesUnreadable } from "../Utils/ScrubRulesUnreadable";
import { LlmModelPrice } from "Common/Types/Telemetry/LlmCostCatalog";
import TraceScrubRule from "Common/Models/DatabaseModels/TraceScrubRule";
import { ScrubRegExp } from "Common/Types/Telemetry/ScrubRule";
import {
  TELEMETRY_EXCEPTION_FLUSH_BATCH_SIZE,
  TELEMETRY_TRACE_FLUSH_BATCH_SIZE,
} from "../Config";
import TelemetryFanInWriter, {
  FanInSubmitResult,
  pushObservedAck,
} from "Common/Server/Utils/Telemetry/TelemetryFanInWriter";
import { isEntrySpan } from "Common/Utils/Telemetry/EntrySpan";
import { readExceptionUserId } from "Common/Utils/Exceptions/ExceptionUserId";
import { withAppInstallationId } from "Common/Types/Rum/MobileAppTelemetry";
import { CloudAppTelemetrySignal } from "Common/Types/Cloud/CloudAppTelemetrySignal";
import {
  EXCEPTION_SOURCE_ATTRIBUTE,
  ExceptionSource,
} from "Common/Types/Telemetry/ExceptionSource";
import TelemetryIngestAttribution from "Common/Server/Utils/Telemetry/TelemetryIngestAttribution";
import { countOtlpSpans } from "Common/Utils/Telemetry/OtlpRecordCount";
import SecurityAddressVaultWriter, {
  SecurityAddressVaultBatch,
} from "Common/Server/Utils/SecurityEvent/AddressVault/SecurityAddressVaultWriter";
import SecurityUserVaultWriter, {
  SecurityUserVaultBatch,
} from "Common/Server/Utils/SecurityEvent/UserVault/SecurityUserVaultWriter";

type CompiledTraceScrubRule = {
  rule: TraceScrubRule;
  regex: ScrubRegExp;
};

type ParsedUnixNano = {
  /*
   * A float of the time, for arithmetic only (calculateDurationNano): at
   * today's epoch it is up to 128 ns off. What is stored and shown - nano,
   * iso, date - is read exactly when the time came as an integer string.
   */
  unixNano: number;
  nano: string;
  iso: string;
  date: Date;
};

type ExceptionEventPayload = {
  projectId: ObjectID;
  primaryEntityId: ObjectID;
  spanId: string;
  traceId: string;
  /*
   * Session replay correlation key, threaded through from the span
   * context. It cannot be recovered from `attributes` below: that field
   * holds the span EVENT attributes with every `exception.*` key removed,
   * so resource and span attributes (where `session.id` actually lives)
   * never reach it.
   */
  sessionId: string;
  /*
   * The user the occurrence happened to (Common/Utils/Exceptions/
   * ExceptionUserId), read from the exception event, then the span and its
   * resource, after the scrub rules; '' when none names one.
   */
  userId: string;
  spanStatusCode: SpanStatus;
  spanName: string;
  message: string;
  stackTrace: string;
  exceptionType: string;
  escaped: boolean | null;
  attributes: JSONObject;
  time: ParsedUnixNano;
  fingerprint: string;
  /*
   * The one a new exception is made under, and those of the exceptions it
   * may already belong to (OccurrenceFingerprints), until
   * submitExceptionsBuffer picks the group's.
   */
  fingerprintV2: string;
  fingerprintCandidates: Array<string>;
  // The private fingerprints an exception found under one moves to (#10619).
  fingerprintRekeys?: Record<string, string> | undefined;
  release: string;
  environment: string;
  parsedFrames: string;
  serviceMetadata: TelemetryServiceMetadata;
};

/*
 * Exception content lifted verbatim from a span's exception event.
 * Deliberately unfingerprinted and unscrubbed: rows are only built
 * AFTER the span has survived the drop filter and passed through the
 * scrub rules, so exception storage sees the same post-scrub view of
 * the data as the Span row itself (mirrors the logs path, which
 * extracts exceptions from the post-scrub log row).
 */
type RawSpanExceptionEvent = {
  message: string;
  stackTrace: string;
  exceptionType: string;
  escaped: boolean | null;
  attributes: JSONObject;
  time: ParsedUnixNano;
};

/*
 * The exception-event attributes that become their own ExceptionInstance
 * columns. Only these are stripped from the stored attribute bag; anything
 * else the emitter sent is kept.
 */
const PROMOTED_EXCEPTION_ATTRIBUTE_KEYS: Array<string> = [
  "exception.message",
  "exception.stacktrace",
  "exception.type",
  "exception.escaped",
];

const SPAN_KIND_BY_OTEL_INT: Record<number, SpanKind> = {
  1: SpanKind.Internal,
  2: SpanKind.Server,
  3: SpanKind.Client,
  4: SpanKind.Producer,
  5: SpanKind.Consumer,
};

class TraceStorageFlushError extends Error {
  public constructor(error: unknown) {
    const message: string =
      error instanceof Error ? error.message : String(error);
    super(`Failed to flush traces to ClickHouse: ${message}`);
    this.name = "TraceStorageFlushError";

    if (error instanceof Error && error.stack) {
      this.stack = `${this.stack}\nCaused by: ${error.stack}`;
    }
  }
}

export default class OtelTracesIngestService extends OtelIngestBaseService {
  /**
   * OTLP wire format encodes span kind as an integer (1=Internal, 2=Server,
   * ...). Filter/drop/scrub expressions configured in the UI compare against
   * the OpenTelemetry string form ('SPAN_KIND_SERVER'). Translate at ingest
   * time so downstream evaluators see a stable string.
   */
  private static mapSpanKind(rawKind: unknown): SpanKind {
    if (typeof rawKind === "number") {
      return SPAN_KIND_BY_OTEL_INT[rawKind] || SpanKind.Internal;
    }
    if (typeof rawKind === "string") {
      const asInt: number = parseInt(rawKind, 10);
      if (!isNaN(asInt) && SPAN_KIND_BY_OTEL_INT[asInt]) {
        return SPAN_KIND_BY_OTEL_INT[asInt]!;
      }
      if (
        rawKind === SpanKind.Server ||
        rawKind === SpanKind.Client ||
        rawKind === SpanKind.Producer ||
        rawKind === SpanKind.Consumer ||
        rawKind === SpanKind.Internal
      ) {
        return rawKind as SpanKind;
      }
    }
    return SpanKind.Internal;
  }

  /*
   * Hand accumulated span rows to the shared fan-in writer, which batches
   * them ACROSS jobs and inserts through a small per-pod concurrency gate
   * (see TelemetryFanInWriter). Awaiting this method is only the writer's
   * acceptance/backpressure gate — durability acks land in `pendingAcks`
   * and MUST be awaited before the job completes (ack-after-flush).
   */
  private static async submitSpansBuffer(
    spans: Array<JSONObject>,
    pendingAcks: Array<Promise<void>>,
    force: boolean = false,
  ): Promise<void> {
    while (
      spans.length >= TELEMETRY_TRACE_FLUSH_BATCH_SIZE ||
      (force && spans.length > 0)
    ) {
      const batch: Array<JSONObject> = spans.splice(
        0,
        Math.min(spans.length, TELEMETRY_TRACE_FLUSH_BATCH_SIZE),
      );

      if (batch.length === 0) {
        continue;
      }

      const submission: FanInSubmitResult = await TelemetryFanInWriter.submit(
        SpanService,
        batch,
      );
      void submission.flushed.then(
        () => {
          TelemetryUsageIngestTracker.recordRows({
            tableName: AnalyticsTableName.Span,
            rows: batch,
            timestampColumn: "startTime",
          });
        },
        () => {
          // Do not meter rows whose ClickHouse flush failed.
        },
      );
      pushObservedAck(pendingAcks, submission.flushed, (error: Error) => {
        return new TraceStorageFlushError(error);
      });
    }
  }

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
        return new TraceStorageFlushError(error);
      });
    }
  }

  @CaptureSpan()
  public static async ingestTraces(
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
        await TracesQueueService.addTraceIngestJob(req as TelemetryRequest);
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
  public static async processTracesFromQueue(
    req: ExpressRequest,
  ): Promise<void> {
    await this.processTracesAsync(req);
  }

  @CaptureSpan()
  @TelemetryBatch()
  private static async processTracesAsync(req: ExpressRequest): Promise<void> {
    /*
     * Durability acks from the fan-in writer, one per submitted batch. The
     * job only completes once every ack has resolved (ack-after-flush), so
     * a payload whose rows never landed fails and is retried by BullMQ.
     * Declared outside the try so the catch can settle them — an error
     * thrown mid-processing must not leave rejected acks unobserved.
     */
    const pendingAcks: Array<Promise<void>> = [];

    try {
      const resourceSpans: JSONArray = req.body["resourceSpans"] as JSONArray;

      if (!resourceSpans || !Array.isArray(resourceSpans)) {
        /*
         * Nothing to ingest: the payload carried no resourceSpans (a
         * body that expired before the worker ran fails its job
         * instead, with TelemetryBodyMissingError). Skip, do NOT
         * throw: this runs in the worker after the 200 was already sent, so
         * throwing only burns retries (the body won't reappear) and masks
         * the real first-attempt error behind "Invalid resourceSpans format".
         */
        logger.warn("No resourceSpans to ingest (empty body); skipping batch.");
        logger.warn(getLogAttributesFromRequest(req as RequestLike));
        return;
      }

      /*
       * Canonicalize host.name casing so the resolved hostIdentifier and
       * the stored resource.host.name attribute share one casing, keeping
       * host-scoped trace queries matching via the fast query path.
       */
      OtelIngestBaseService.normalizeHostNameAttributesInPlace(resourceSpans);

      // Whose telemetry the batch is: null for most projects (#6355, #6386).
      const attribution: TelemetryIngestAttribution | null =
        (req as TelemetryRequest).telemetryIngestAttribution || null;
      const budgetMeter: TelemetryIngestionBudgetBatchMeter | null =
        (req as TelemetryRequest).telemetryIngestionBudgetMeter || null;

      /*
       * OBI v0.14 records its own requests to a Node.js app's inspector,
       * made while injecting its agent, as that app's SERVER spans. Found
       * before the span loop because OBI writes their "in queue" /
       * "processing" children ahead of them, and dropped in it. See
       * ObiNodeInspectorSpan.
       */
      const obiNodeInspectorRequestSpans: Set<string> =
        collectObiNodeInspectorRequestSpans(resourceSpans);
      let obiNodeInspectorSpansDropped: number = 0;

      const dbSpans: Array<JSONObject> = [];
      const dbExceptions: Array<JSONObject> = [];
      /*
       * Pending TelemetryException (Postgres) upserts for this batch.
       * The old code did one fire-and-forget findOneBy + update/create
       * pair per exception event, which (a) burnt one Postgres
       * round-trip per event and (b) lost occuranceCount increments
       * under concurrent writes because the +1 was read-modify-write
       * in JS. We now buffer the payloads and flush them in one
       * batched ON CONFLICT statement (per
       * ExceptionUtil.saveOrUpdateTelemetryExceptionsBatch) at the
       * end of the worker job, which collapses thousands of
       * round-trips into one and lets Postgres do the increment
       * atomically.
       */
      const pendingExceptionUpserts: Array<TelemetryExceptionPayload> = [];
      const serviceDictionary: Dictionary<TelemetryServiceMetadata> = {};
      let totalSpansProcessed: number = 0;

      const projectId: ObjectID = (req as TelemetryRequest).projectId;
      const projectIdString: string = projectId.toString();

      /*
       * CLIENT spans that call a database get that server's endpoint key on
       * their own row. Memoized for this request only — see
       * DatabaseCallEntityKeys.
       */
      const databaseCallEntityKeys: DatabaseCallEntityKeyResolver =
        new DatabaseCallEntityKeyResolver(projectId);

      /*
       * Messaging spans (any kind but SERVER) get the key of the queue they
       * publish to, consume from or settle on, on their own row. Memoized
       * for this request only — see MessagingEntityKeys.
       */
      const messagingEntityKeys: MessagingEntityKeyResolver =
        new MessagingEntityKeyResolver(projectId);

      /*
       * A span from OSProfiler's driver gets the key of each OpenStack part
       * its request names, on its own row. Memoized for this request only —
       * see OpenStackTraceEntityKeys.
       */
      const openStackTraceEntityKeys: OpenStackTraceEntityKeyResolver =
        new OpenStackTraceEntityKeyResolver(projectId);

      /*
       * Load trace pipeline artifacts once per batch (60s cached inside
       * services), each on its own: one that cannot be read is skipped,
       * and never costs the batch the others - its scrub rules (#12281).
       * Scrub rules the project is known to have, never read on this
       * server and unreadable now, fail the batch instead: it is not
       * stored without them, and is tried again (#12550).
       */
      const [dropFilters, scrubRules, pipelines, modelPriceOverrides]: [
        Array<LoadedTraceDropFilter>,
        Array<CompiledTraceScrubRule>,
        Array<LoadedTracePipeline>,
        Array<LlmModelPrice>,
      ] = await Promise.all([
        loadProjectConfigOrNone({
          surface: "OTLP traces",
          what: "trace drop filters",
          projectId: projectId,
          load: (): Promise<Array<LoadedTraceDropFilter>> => {
            return TraceDropFilterService.loadDropFilters(projectId);
          },
          none: [],
        }),
        loadProjectConfigOrNone({
          surface: "OTLP traces",
          what: "trace scrub rules",
          projectId: projectId,
          load: (): Promise<Array<CompiledTraceScrubRule>> => {
            return TraceScrubRuleService.loadScrubRules(projectId);
          },
          none: [],
        }),
        loadProjectConfigOrNone({
          surface: "OTLP traces",
          what: "trace pipelines",
          projectId: projectId,
          load: (): Promise<Array<LoadedTracePipeline>> => {
            return TracePipelineService.loadPipelines(projectId);
          },
          none: [],
        }),
        loadProjectConfigOrNone({
          surface: "OTLP traces",
          what: "LLM model prices",
          projectId: projectId,
          load: (): Promise<Array<LlmModelPrice>> => {
            return LlmModelPriceService.loadModelPrices(projectId);
          },
          none: [],
        }),
      ]);

      /*
       * The addresses and users this batch's Hash rules hide, kept for
       * Security Events' vaults when Security Events reads the project's
       * traces (#10395, #10632): null - and nothing kept - otherwise.
       * Both vault initializers are independent, so start them in parallel.
       */
      const [addressVault, userVault]: [
        SecurityAddressVaultBatch | null,
        SecurityUserVaultBatch | null,
      ] = await Promise.all([
        SecurityAddressVaultWriter.startBatch({
          projectId: projectId,
          signal: "trace",
          scrubRules: scrubRules,
        }),
        SecurityUserVaultWriter.startBatch({
          projectId: projectId,
          signal: "trace",
          scrubRules: scrubRules,
        }),
      ]);

      /*
       * The event loop is handed back by the time the work took, not every
       * so many spans: a span's work grows with what it carries - up to
       * 10,000 values inside its lists and maps, each read by every scrub
       * rule - so 200 large spans held the loop for seconds. One budget for
       * the batch, asked before each resource, scope and span
       * (Common/Server/Utils/EventLoop.ts).
       */
      const eventLoopBudget: EventLoopBudget = new EventLoopBudget();

      for (const resourceSpan of resourceSpans) {
        try {
          if (eventLoopBudget.isSpent()) {
            await eventLoopBudget.handBack();
          }
          const resourceAttributes_raw: JSONArray =
            ((resourceSpan["resource"] as JSONObject)?.[
              "attributes"
            ] as JSONArray) || [];

          /*
           * Canonicalise cloud.platform on the wire shape before the
           * auto-discovery gates read it and before it is flattened onto
           * every row — see OtelIngestBaseService.normalizeCloudPlatformAttribute.
           */
          this.normalizeCloudPlatformAttribute(resourceAttributes_raw);
          this.stampServerlessFunctionNameAttribute(resourceAttributes_raw);

          /*
           * OSProfiler's driver names nova-compute nova-nova-compute. Put
           * right on the wire shape, before the Service row and the entity
           * keys are read from it - see OpenStackTraces. Nothing for any
           * other block, at the cost of a look at each scope's name.
           */
          const openStackDriverService: OpenStackDriverService | null =
            normalizeOSProfilerResourceInPlace(resourceSpan as JSONObject);

          // Producer-declared entities (authoritative when present).
          const resourceEntityRefs: Array<ResourceEntityRef> =
            OtelPayloadDecoder.getEntityRefsFromResource(
              resourceSpan["resource"] as JSONObject | undefined,
            );

          /*
           * K8s cluster and Docker host discovery are independent — they
           * inspect different resource attributes and don't share state.
           * Run them concurrently so per-resource Postgres latency
           * collapses from `t(k8s) + t(docker)` to `max(t(k8s), t(docker))`.
           * `autoDiscoverHost` still has to wait because it consumes
           * the two ids above.
           */
          const [kubernetesClusterId, dockerHostId, podmanHostId]: [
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
          ]);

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
            }),
            this.autoDiscoverServerless({
              projectId,
              attributes: resourceAttributes_raw,
            }),
            this.autoDiscoverCloudResource({
              projectId,
              attributes: resourceAttributes_raw,
              signal: CloudAppTelemetrySignal.Traces,
            }),
            this.autoDiscoverRum({
              projectId,
              attributes: resourceAttributes_raw,
              signal: RumTelemetrySignal.Traces,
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
              serverlessFunctionId,
              cloudResourceId,
              rumApplicationId,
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
              records: countOtlpSpans(resourceSpan),
            }))
          ) {
            budgetMeter?.recordDroppedRows();
            continue;
          }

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
            ...TelemetryUtil.getAttributes({
              items: resourceAttributes_raw,
              prefixKeysWithString: "resource",
            }),
          };

          /*
           * The calling application's side of database endpoint
           * canonicalization (namespace, cluster), built lazily on this
           * block's first database CLIENT span.
           */
          const databaseCaller: DatabaseCallerSource = new DatabaseCallerSource(
            resourceAttributes,
          );

          const scopeSpans: JSONArray = resourceSpan["scopeSpans"] as JSONArray;

          if (!scopeSpans || !Array.isArray(scopeSpans)) {
            logger.warn("Invalid scopeSpans format, skipping resource span");
            continue;
          }

          for (const scopeSpan of scopeSpans) {
            try {
              if (eventLoopBudget.isSpent()) {
                await eventLoopBudget.handBack();
              }
              const spans: JSONArray = scopeSpan["spans"] as JSONArray;

              if (!spans || !Array.isArray(spans)) {
                logger.warn("Invalid spans format, skipping scope span");
                continue;
              }

              /*
               * The scope envelope is invariant for every span under this
               * scopeSpan, so its `scope.`-prefixed key map is built once
               * here instead of once per span. Merged LAST into each span's
               * attribute map below, which preserves the historical
               * precedence: scope keys overwrite resource and span
               * attributes on collision.
               */
              const prefixedScopeAttributes: Dictionary<
                AttributeType | Array<AttributeType>
              > = TelemetryUtil.getPrefixedScopeAttributes(
                scopeSpan["scope"] as JSONObject | undefined,
              );

              const isOSProfilerScope: boolean = isOSProfilerDriverScope(
                scopeSpan["scope"],
              );
              const isOsloScope: boolean = isOpenStackNativeScope(
                scopeSpan["scope"],
              );

              for (const span of spans) {
                try {
                  if (eventLoopBudget.isSpent()) {
                    await eventLoopBudget.handBack();
                  }

                  /*
                   * One fresh attribute map per span (downstream scrub /
                   * pipeline transforms mutate it, so spans must never share
                   * one), merged from ordered sources - same key-collision
                   * winners (resource < span attributes < scope.*) and same
                   * key order as the historical spread + per-span scope
                   * loop - while the scope prefixing happens once per
                   * scopeSpan (see above). mergeOwnValues keeps a span
                   * attribute named __proto__ as a key, and copies by
                   * spread, which costs a twentieth of the key-by-key
                   * Object.assign it replaces (#6086).
                   */
                  const spanAttributes: Dictionary<
                    AttributeType | Array<AttributeType>
                  > = mergeOwnValues<AttributeType | Array<AttributeType>>(
                    resourceAttributes,
                    TelemetryUtil.getAttributes({
                      items: (span["attributes"] as JSONArray) || [],
                      prefixKeysWithString: "",
                    }),
                    prefixedScopeAttributes,
                  );

                  const spanId: string = this.convertBase64ToHexSafe(
                    span["spanId"] as string | undefined,
                  );
                  const traceId: string = this.convertBase64ToHexSafe(
                    span["traceId"] as string | undefined,
                  );

                  /*
                   * The browser recorder's member of the W3C trace state
                   * (see Common/Utils/Rum/SessionTraceState): the replay
                   * session id, which every service continuing a page's
                   * request inherits, plus - when the recorder minted the
                   * traceparent - the id of a browser parent span that is
                   * never exported. It decides three row fields
                   * (sessionId, parentSpanId, isRootSpan), so it is read
                   * before any of them. The stored traceState is what is
                   * left once the member is removed: the session id then
                   * lives only in the sessionId column, the one session
                   * erasure deletes by.
                   */
                  const parsedTraceState: ParsedSessionTraceState =
                    parseSessionTraceState(span["traceState"]);
                  const sessionTraceState: SessionTraceState | null =
                    parsedTraceState.sessionTraceState;
                  const traceState: string =
                    parsedTraceState.remainingTraceState;

                  /*
                   * A span whose parent is the recorder's minted parent is
                   * the entry span of a trace the browser started. That
                   * parent never arrives, so without this the span would
                   * never count as a root and would carry a missing-parent
                   * flag. Blanked here, before the evaluation row exists,
                   * so drop filters, scrub rules and pipelines all see the
                   * repaired span. Every other span of the trace has a
                   * real parent and never matches.
                   */
                  const wireParentSpanId: string = this.convertBase64ToHexSafe(
                    span["parentSpanId"] as string | undefined,
                  );

                  /*
                   * A span from OSProfiler's driver, read as it arrives: what
                   * a traced call was handed comes out of its attributes for
                   * good, and its name, kind, parent and failure are put
                   * right - see OpenStackTraces. Before the evaluation row,
                   * so drop filters, scrub rules and pipelines see it as it
                   * is stored, and before the attribute keys are read.
                   */
                  const openStackSpan: OpenStackDriverSpan | null =
                    isOSProfilerScope
                      ? readOSProfilerSpanInPlace({
                          name: (span["name"] as string) || "",
                          kind: OtelTracesIngestService.mapSpanKind(
                            span["kind"],
                          ),
                          traceId: traceId,
                          parentSpanId: wireParentSpanId,
                          attributes: spanAttributes as JSONObject,
                          events: span["events"],
                          service: openStackDriverService,
                        })
                      : isOsloScope
                        ? readOpenStackNativeSpanInPlace({
                            name: (span["name"] as string) || "",
                            kind: OtelTracesIngestService.mapSpanKind(
                              span["kind"],
                            ),
                            parentSpanId: wireParentSpanId,
                            attributes: spanAttributes as JSONObject,
                            events: span["events"],
                            status: span["status"],
                            service: openStackDriverService,
                          })
                        : null;

                  // Nothing hangs under one of these, so nothing is orphaned.
                  if (openStackSpan?.saysNothing) {
                    continue;
                  }

                  const parentSpanId: string = openStackSpan
                    ? openStackSpan.parentSpanId
                    : sessionTraceState !== null &&
                        sessionTraceState.syntheticParentSpanId !== null &&
                        wireParentSpanId ===
                          sessionTraceState.syntheticParentSpanId
                      ? ""
                      : wireParentSpanId;

                  const startTime: ParsedUnixNano = this.safeParseUnixNano(
                    (span as JSONObject)["startTimeUnixNano"] as
                      | string
                      | number
                      | undefined,
                    "span startTimeUnixNano",
                  );
                  const endTime: ParsedUnixNano = this.safeParseUnixNano(
                    (span as JSONObject)["endTimeUnixNano"] as
                      | string
                      | number
                      | undefined,
                    "span endTimeUnixNano",
                  );

                  const durationUnixNano: string = this.calculateDurationNano(
                    startTime,
                    endTime,
                  );

                  let statusCode: SpanStatus = SpanStatus.Unset;
                  let statusMessage: string = "";
                  try {
                    statusCode = this.getSpanStatusCode(
                      span["status"] as JSONObject,
                    );
                    statusMessage =
                      ((span["status"] as JSONObject)?.["message"] as string) ||
                      "";
                  } catch (statusError) {
                    logger.warn(
                      `Error processing span status: ${statusError instanceof Error ? statusError.message : String(statusError)}`,
                    );
                  }

                  // The driver never sets a span's status: see OpenStackTraces.
                  if (openStackSpan?.isFailed) {
                    statusCode = SpanStatus.Error;
                    statusMessage = openStackSpan.statusMessage;
                  }

                  const spanName: string = openStackSpan
                    ? openStackSpan.name
                    : (span["name"] as string) || "";
                  /*
                   * OBI v0.14 reports a Kafka / MQTT / NATS exchange it saw
                   * on the receiving side (a broker, a subscriber handed a
                   * delivery) as PRODUCER / CONSUMER; v0.13 and every
                   * consumer of span kinds here treat it as SERVER, so it is
                   * stored as SERVER, and so are a broker's spans OBI types
                   * client-side: a NATS MSG it wrote, and an MQTT or NATS
                   * publish to a subscriber at an ephemeral port — except
                   * a NATS client's split delivery naming its broker, kept
                   * CONSUMER (the cases are in
                   * ObiReceivingSideMessagingSpan). Decided before the
                   * evaluation row, so drop filters, scrub rules, pipelines
                   * and the entity keys all see the stored kind.
                   */
                  const spanKind: SpanKind = openStackSpan
                    ? (openStackSpan.kind as SpanKind)
                    : normalizeObiReceivingSideMessagingSpanKind({
                        kind: OtelTracesIngestService.mapSpanKind(span["kind"]),
                        attributes: spanAttributes,
                      });

                  /*
                   * OBI's own Node.js inspector requests and their
                   * sub-spans. Dropped before the evaluation row, so no drop
                   * filter, scrub rule, pipeline or exception row sees them.
                   */
                  if (
                    obiNodeInspectorRequestSpans.size > 0 &&
                    isObiNodeInspectorSpan(
                      {
                        kind: spanKind,
                        name: spanName,
                        traceId: traceId,
                        spanId: spanId,
                        parentSpanId: wireParentSpanId,
                        attributes: spanAttributes,
                      },
                      obiNodeInspectorRequestSpans,
                    )
                  ) {
                    obiNodeInspectorSpansDropped++;
                    continue;
                  }

                  /*
                   * OBI records a ClickHouse statement sent over HTTP as a
                   * bare `POST /` and a BullMQ queue operation as a bare
                   * `evalsha`; each gets its protocol's attributes, name
                   * and kind here (a BullMQ settle is stored as CONSUMER),
                   * and OBI's span.metrics.skip note comes off its spans —
                   * see ObiSpanSemantics. Decided before the evaluation
                   * row and the attribute keys, so drop filters, scrub
                   * rules, pipelines, discovery and the entity keys all
                   * see the stored span.
                   */
                  const obiSpan: ObiStoredSpan = applyObiSpanSemantics({
                    name: spanName,
                    kind: spanKind,
                    attributes: spanAttributes,
                  });

                  /*
                   * Stored as a ClickHouse Array column and only read
                   * back as an unordered set. Skip the sort the shared
                   * TelemetryUtil.getAttributeKeys helper does — it's
                   * an O(N log N) cost per record that the downstream
                   * consumers do not depend on.
                   */
                  const attributeKeys: Array<string> =
                    Object.keys(spanAttributes);

                  let spanEvents: Array<JSONObject> = [];
                  let hasException: boolean = false;
                  let rawSpanExceptions: Array<RawSpanExceptionEvent> = [];
                  try {
                    const spanEventsResult: {
                      events: Array<JSONObject>;
                      hasException: boolean;
                      rawExceptions: Array<RawSpanExceptionEvent>;
                    } = this.getSpanEvents(span["events"] as JSONArray);
                    spanEvents = spanEventsResult.events;
                    hasException = spanEventsResult.hasException;
                    rawSpanExceptions = spanEventsResult.rawExceptions;
                  } catch (eventsError) {
                    logger.warn(
                      `Error processing span events: ${eventsError instanceof Error ? eventsError.message : String(eventsError)}`,
                    );
                    spanEvents = [];
                  }

                  let spanLinks: Array<JSONObject> = [];
                  try {
                    spanLinks = this.getSpanLinks(span["links"] as JSONArray);
                  } catch (linksError) {
                    logger.warn(
                      `Error processing span links: ${linksError instanceof Error ? linksError.message : String(linksError)}`,
                    );
                    spanLinks = [];
                  }

                  /*
                   * Denormalize first-class LLM / GenAI / agent fields (if any)
                   * from the span attributes for fast AI-observability queries.
                   * Project price overrides join the built-in catalog in the
                   * cost fallback for spans that report tokens but no cost.
                   */
                  const llmFields: LlmSpanFields = LlmSpanUtil.extract(
                    spanAttributes,
                    modelPriceOverrides,
                    /*
                     * The answer checks (llmIssues) also read the span's
                     * status and events: a failed call, a choice event's
                     * finish reason, an evaluation result.
                     */
                    { statusCode: statusCode, events: spanEvents },
                  );

                  /*
                   * Fast path when the project has no trace drop filters:
                   * construct the final span row in ONE object literal in
                   * exact byte-for-byte column order instead of building a
                   * 43-field evaluationRow and spread-copying all 43 fields
                   * into a second object. When drop filters exist, keep the
                   * two-phase path so dropped spans never pay for _id /
                   * createdAt / retentionDate.
                   */
                  let spanRow: JSONObject;
                  if (dropFilters.length === 0) {
                    const ingestionStamp: IngestionStamp = getIngestionStamp();
                    const retentionDays: number =
                      resolveTelemetryRetentionInDays({
                        pillar: "traces",
                        bucketKey: statusCode,
                        serviceConfig: serviceMetadata.serviceRetentionConfig,
                        serviceRetentionInDays:
                          serviceMetadata.serviceRetentionInDays,
                        projectConfig: serviceMetadata.projectRetentionConfig,
                        projectRetentionInDays:
                          serviceMetadata.projectRetentionInDays,
                      });
                    spanRow = this.buildSpanRow({
                      projectIdString: projectIdString,
                      primaryEntityIdString: primaryEntityIdString,
                      entityKeys: resourceEntityKeys,
                      scalarEntityKeys: resourceScalarEntityKeys,
                      attributes: spanAttributes,
                      attributeKeys: attributeKeys,
                      traceId: traceId,
                      spanId: spanId,
                      sessionTraceState: sessionTraceState,
                      parentSpanId: parentSpanId,
                      traceState: traceState,
                      statusCode: statusCode,
                      statusMessage: statusMessage,
                      name: obiSpan.name,
                      kind: obiSpan.kind,
                      startTime: startTime,
                      endTime: endTime,
                      durationUnixNano: durationUnixNano,
                      events: spanEvents,
                      links: spanLinks,
                      hasException: hasException,
                      isRootSpan: !parentSpanId || parentSpanId === "",
                      llmFields: llmFields,
                      serviceMetadata: serviceMetadata,
                      stamps: {
                        id: ObjectID.generateTimeOrdered().toString(),
                        createdAt: ingestionStamp.db,
                        retentionDate: getRetentionDateDb(
                          ingestionStamp,
                          retentionDays,
                        ),
                      },
                    });
                  } else {
                    const spanEvaluationRow: JSONObject = this.buildSpanRow({
                      projectIdString: projectIdString,
                      primaryEntityIdString: primaryEntityIdString,
                      entityKeys: resourceEntityKeys,
                      scalarEntityKeys: resourceScalarEntityKeys,
                      attributes: spanAttributes,
                      attributeKeys: attributeKeys,
                      traceId: traceId,
                      spanId: spanId,
                      sessionTraceState: sessionTraceState,
                      parentSpanId: parentSpanId,
                      traceState: traceState,
                      statusCode: statusCode,
                      statusMessage: statusMessage,
                      name: obiSpan.name,
                      kind: obiSpan.kind,
                      startTime: startTime,
                      endTime: endTime,
                      durationUnixNano: durationUnixNano,
                      events: spanEvents,
                      links: spanLinks,
                      hasException: hasException,
                      isRootSpan: !parentSpanId || parentSpanId === "",
                      llmFields: llmFields,
                      serviceMetadata: serviceMetadata,
                    });

                    if (
                      TraceDropFilterService.shouldDropSpan(
                        spanEvaluationRow,
                        dropFilters,
                      )
                    ) {
                      budgetMeter?.recordDroppedRows();
                      continue;
                    }

                    spanRow = this.finalizeSpanRow({
                      evaluationRow: spanEvaluationRow,
                      statusCode: statusCode,
                      serviceMetadata: serviceMetadata,
                    });
                  }

                  if (scrubRules.length > 0) {
                    spanRow = TraceScrubRuleService.scrubSpan(
                      spanRow,
                      scrubRules,
                      addressVault,
                      { hashedUsers: userVault },
                    );
                  }

                  if (pipelines.length > 0) {
                    spanRow = TracePipelineService.processSpan(
                      spanRow,
                      pipelines,
                    );

                    /*
                     * A Span Kind Remapper can turn an INTERNAL span into a
                     * SERVER one (or back): the span is an entry span by the
                     * kind it is stored with, as the column's DEFAULT
                     * expression would read it.
                     */
                    spanRow["isEntrySpan"] = isEntrySpan({
                      isRootSpan: spanRow["isRootSpan"] === true,
                      kind: spanRow["kind"],
                    });
                  }

                  /*
                   * An AI call is stored with the answer issues of the
                   * status it is STORED with (a pipeline's StatusRemapper
                   * can change it), and with a preview of the person's
                   * message read off the attributes it is stored with - after
                   * the scrub rules and pipelines above, so a redaction in
                   * the prompt is a redaction in the preview.
                   */
                  if (spanRow["isLlmSpan"] === true) {
                    spanRow["llmIssues"] = LlmSpanUtil.withFinalStatus({
                      issues: llmFields.llmIssues,
                      failedWithoutStatus: llmFields.llmFailedWithoutStatus,
                      statusCode: spanRow["statusCode"] as number,
                    });
                    spanRow["llmUserMessagePreview"] =
                      LlmSpanUtil.getUserMessagePreview({
                        attributes: spanRow["attributes"],
                        events: spanRow["events"],
                      });
                  }

                  /*
                   * A CLIENT span that calls a database belongs to that
                   * database too. Keyed off the FINAL row — a scrubbed
                   * server.address never becomes an identity — and added
                   * as a new array: until now the row's entityKeys IS the
                   * resource's shared array (sibling spans and exception
                   * rows read it), which must never change.
                   */
                  databaseCallEntityKeys.appendToClientSpanRow(
                    spanRow,
                    databaseCaller,
                  );

                  /*
                   * A messaging span belongs to its queue too — same rules:
                   * the FINAL row (a scrubbed destination names no queue),
                   * a new array, and nothing but a kind check and a few
                   * key lookups for spans that are not messaging.
                   */
                  messagingEntityKeys.appendToSpanRow(spanRow);

                  /*
                   * A span from OSProfiler's driver or from oslo belongs to each
                   * OpenStack part its request names, for that part's page to find.
                   */
                  if (isOSProfilerScope || isOsloScope) {
                    openStackTraceEntityKeys.appendToSpanRow(spanRow);
                  }

                  /*
                   * Exception rows are only built for spans that survived
                   * the drop filter, and on post-scrub content — see
                   * collectSpanExceptions.
                   */
                  if (rawSpanExceptions.length > 0) {
                    const exceptionsBefore: number = dbExceptions.length;
                    this.collectSpanExceptions({
                      rawExceptions: rawSpanExceptions,
                      spanContext: {
                        projectId: projectId,
                        primaryEntityId: primaryEntityId,
                        spanId: spanId,
                        traceId: traceId,
                        /*
                         * Read back off the POST-scrub, post-pipeline spanRow
                         * rather than the locals captured before it, for the
                         * same reason sessionId below is: the exception row
                         * and the span row must never disagree. A project's
                         * StatusRemapper processor rewrites
                         * spanRow["statusCode"], and using the pre-pipeline
                         * local here silently left the exception row on the
                         * un-remapped status — making the one user-facing
                         * lever for reclassifying a span ineffective on
                         * exceptions.
                         */
                        spanStatusCode:
                          (spanRow["statusCode"] as SpanStatus) ?? statusCode,
                        spanName: (spanRow["name"] as string) || obiSpan.name,
                        /*
                         * Read back off the POST-scrub, post-pipeline
                         * spanRow rather than recomputed from
                         * spanAttributes, so the exception row and the
                         * span row can never disagree about which session
                         * this was: if a scrub rule or pipeline rewrote
                         * the span's sessionId, the exception inherits the
                         * same rewrite.
                         */
                        sessionId: (spanRow["sessionId"] as string) || "",
                        resourceAttributes: resourceAttributes,
                        // Post-scrub, post-pipeline, for the same reason.
                        spanAttributes:
                          (spanRow["attributes"] as JSONObject) || {},
                        serviceMetadata: serviceDictionary[serviceName]!,
                      },
                      scrubRules: scrubRules,
                      dbExceptions: dbExceptions,
                      pendingExceptionUpserts: pendingExceptionUpserts,
                    });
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

                  dbSpans.push(spanRow);
                  budgetMeter?.recordRow({
                    tableName: AnalyticsTableName.Span,
                    row: spanRow,
                  });
                  totalSpansProcessed++;

                  if (dbSpans.length >= TELEMETRY_TRACE_FLUSH_BATCH_SIZE) {
                    await this.submitSpansBuffer(dbSpans, pendingAcks);
                  }

                  if (
                    dbExceptions.length >= TELEMETRY_EXCEPTION_FLUSH_BATCH_SIZE
                  ) {
                    await this.submitExceptionsBuffer(
                      dbExceptions,
                      pendingAcks,
                    );
                  }
                } catch (spanError) {
                  if (spanError instanceof TraceStorageFlushError) {
                    throw spanError;
                  }
                  logger.error("Error processing individual span:", {
                    projectId: projectId.toString(),
                  });
                  logger.error(spanError, {
                    projectId: projectId.toString(),
                  });
                }
              }
            } catch (scopeError) {
              if (scopeError instanceof TraceStorageFlushError) {
                throw scopeError;
              }
              logger.error("Error processing scope span:", {
                projectId: projectId.toString(),
              });
              logger.error(scopeError, {
                projectId: projectId.toString(),
              });
            }
          }
        } catch (resourceError) {
          if (resourceError instanceof TraceStorageFlushError) {
            throw resourceError;
          }
          logger.error("Error processing resource span:", {
            projectId: projectId.toString(),
          });
          logger.error(resourceError, {
            projectId: projectId.toString(),
          });
        }
      }

      // The batch's attribution, counted in one round trip (#6355, #6386).
      await attribution?.settle();

      await this.submitSpansBuffer(dbSpans, pendingAcks, true);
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
        /*
         * Flush the Postgres TelemetryException upserts in one
         * batched ON CONFLICT statement (chunked internally). Wrap
         * in a local try so a Postgres outage cannot fail the whole
         * worker job — the ClickHouse-side ExceptionInstance rows
         * have already been queued in `dbExceptions` above and are
         * the source of truth; the TelemetryException Postgres
         * table is a denormalised summary used by the dashboard.
         * Losing one flush under failure produces a stale dashboard
         * count, not lost telemetry data.
         */
        ExceptionUtil.saveOrUpdateTelemetryExceptionsBatch(
          pendingExceptionUpserts,
        ).catch((err: Error) => {
          logger.error(
            "Telemetry exception batch upsert failed; dashboard counts may lag this batch.",
            getLogAttributesFromRequest(req as RequestLike),
          );
          logger.error(err);
        }),
      ]);

      if (totalSpansProcessed > 0) {
        ActiveTelemetryProjects.markActive(projectId);
      }

      // The spans are stored: their hashed addresses and users go to the vaults, on their own.
      addressVault?.write();
      userVault?.write();

      if (obiNodeInspectorSpansDropped > 0) {
        logger.debug(
          `Dropped ${obiNodeInspectorSpansDropped} spans of OBI's Node.js inspector requests for project: ${projectId}`,
        );
      }

      if (totalSpansProcessed === 0) {
        // A request of nothing but OBI's inspector spans is not invalid.
        if (obiNodeInspectorSpansDropped === 0) {
          logger.warn("No valid spans were processed from the request");
        }
        return;
      }

      try {
        AppMetrics.getIngestRecordsCounter().add(totalSpansProcessed, {
          "telemetry.signal": "traces",
        });
        SpanUtil.addAttributesToCurrentSpan({
          "telemetry.records": totalSpansProcessed,
        });
      } catch {
        // Ignore self-observability errors.
      }

      logger.debug(
        `Successfully processed ${totalSpansProcessed} spans for project: ${(req as TelemetryRequest).projectId}`,
      );

      try {
        dbSpans.length = 0;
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
       * thrown mid-processing (span parse failure, lost body, ...) must
       * not leave still-pending ack promises to reject unobserved later.
       * The original error stays the one reported to BullMQ.
       */
      await Promise.allSettled(pendingAcks);

      // Logged where its scrub rules failed to load, once a minute (#12550).
      if (!isScrubRulesUnreadable(error)) {
        logger.error(
          "Critical error in processTracesAsync:",
          getLogAttributesFromRequest(req as RequestLike),
        );
        logger.error(error, getLogAttributesFromRequest(req as RequestLike));
      }
      throw error;
    }
  }

  private static getSpanStatusCode(status: JSONObject): SpanStatus {
    let spanStatusCode: SpanStatus = SpanStatus.Unset;

    if (status?.["code"] && typeof status["code"] === "number") {
      spanStatusCode = status["code"] as number;
    } else if (status?.["code"] && typeof status["code"] === "string") {
      if (status["code"] === "STATUS_CODE_UNSET") {
        spanStatusCode = SpanStatus.Unset;
      } else if (status["code"] === "STATUS_CODE_OK") {
        spanStatusCode = SpanStatus.Ok;
      } else if (status["code"] === "STATUS_CODE_ERROR") {
        spanStatusCode = SpanStatus.Error;
      }
    }

    return spanStatusCode;
  }

  private static getSpanEvents(events: JSONArray): {
    events: Array<JSONObject>;
    hasException: boolean;
    rawExceptions: Array<RawSpanExceptionEvent>;
  } {
    const spanEvents: Array<JSONObject> = [];
    const rawExceptions: Array<RawSpanExceptionEvent> = [];
    let hasException: boolean = false;

    if (events && Array.isArray(events)) {
      for (const event of events) {
        try {
          const eventObject: JSONObject = event as JSONObject;
          const parsedTime: ParsedUnixNano = this.safeParseUnixNano(
            eventObject["timeUnixNano"] as string | number | undefined,
            "span event timeUnixNano",
          );

          const eventAttributes: JSONObject = TelemetryUtil.getAttributes({
            items: (eventObject["attributes"] as JSONArray) || [],
            prefixKeysWithString: "",
          });

          const eventName: string = (eventObject["name"] as string) || "";

          spanEvents.push({
            time: parsedTime.iso,
            timeUnixNano: parsedTime.nano,
            name: eventName,
            attributes: eventAttributes,
          });

          if (eventName === SpanEventType.Exception) {
            /*
             * An emitter can declare that this exception is not a defect —
             * invalid input it rejected, or a credential it correctly refused.
             * Honour that and file no Issue.
             *
             * OneUptime's own services never take this branch: they emit a
             * differently-named "fault" event instead, which does not reach
             * here at all. This exists so any customer SDK can get the same
             * treatment by setting one attribute on the event, without having
             * to rename it.
             *
             * Deliberately narrow: only the two non-actionable classes are
             * honoured. An unrecognised value, "code-fault", "infrastructure",
             * "unknown" or an absent attribute all fall through and become an
             * Issue — an emitter cannot silence itself by accident.
             */
            if (isNonActionableErrorClass(eventAttributes["error.class"])) {
              continue;
            }

            hasException = true;

            const escapedParsed: boolean | null = this.toBoolean(
              eventAttributes["exception.escaped"],
            );

            /*
             * Strip only the keys promoted to their own columns. Everything
             * else the emitter attached — notably `exception.code`, which
             * carries the HTTP status or the Postgres SQLSTATE — survives into
             * the stored attribute bag, which is what keeps history
             * re-classifiable later. Previously every `exception.*` key was
             * dropped, discarding that evidence for a few bytes.
             */
            // Copied with every key, one named __proto__ too.
            const exceptionAttributes: JSONObject =
              copyOwnValues(eventAttributes);
            for (const key of PROMOTED_EXCEPTION_ATTRIBUTE_KEYS) {
              delete exceptionAttributes[key];
            }

            /*
             * Only lift the raw content here. Fingerprinting and row
             * building happen in collectSpanExceptions AFTER the span
             * has cleared the drop filter and scrub rules — a dropped
             * span must not leave exception rows behind, and scrubbed
             * secrets must not survive in the exception copy of the
             * event attributes.
             */
            rawExceptions.push({
              message: (eventAttributes["exception.message"] as string) || "",
              stackTrace:
                (eventAttributes["exception.stacktrace"] as string) || "",
              exceptionType:
                (eventAttributes["exception.type"] as string) || "",
              /*
               * Preserve the tri-state. Absent means UNKNOWN, not "handled" —
               * and inventing `false` was affirmatively wrong for span
               * exceptions, which by construction escaped the span that
               * recorded them. The column is Nullable and the logs path
               * already keeps null; this makes the traces path agree.
               */
              escaped: escapedParsed,
              attributes: exceptionAttributes,
              time: parsedTime,
            });
          }
        } catch (eventError) {
          logger.warn(
            `Error processing span event: ${eventError instanceof Error ? eventError.message : String(eventError)}`,
          );
        }
      }
    }

    return { events: spanEvents, hasException, rawExceptions };
  }

  /*
   * Build ClickHouse ExceptionInstance rows + Postgres TelemetryException
   * upsert payloads for a span's exception events. Runs post-drop and
   * post-scrub: stored content is the scrubbed view, while the fingerprint
   * hashes the pre-scrub content to keep existing group identities stable
   * (see the comment at the getOccurrenceFingerprints call).
   *
   * Buffering rationale: the legacy code called
   * ExceptionUtil.saveOrUpdateTelemetryException fire-and-forget per
   * event, which produced one Postgres round-trip per exception and lost
   * occuranceCount increments under concurrent writes. Aggregation by
   * fingerprint + atomic increment now happens inside
   * saveOrUpdateTelemetryExceptionsBatch at the end of the worker job.
   *
   * Every primaryEntityType gets a TelemetryException summary row. The
   * table's primaryEntityId is polymorphic (the FK to Service was
   * dropped), so exceptions from Host / DockerHost / KubernetesCluster
   * and unattributed (Unknown) telemetry land in the Issues list too —
   * attributed by primaryEntityType — instead of being dropped from the
   * summary.
   */
  private static collectSpanExceptions(data: {
    rawExceptions: Array<RawSpanExceptionEvent>;
    spanContext: {
      projectId: ObjectID;
      primaryEntityId: ObjectID;
      spanId: string;
      traceId: string;
      spanStatusCode: SpanStatus;
      spanName: string;
      /*
       * Threaded through explicitly because rawException.attributes is
       * the span EVENT attribute bag, which never contains resource or
       * span attributes: `session.id` is invisible from inside this
       * function otherwise.
       */
      sessionId: string;
      resourceAttributes: Dictionary<AttributeType | Array<AttributeType>>;
      /*
       * The span's attributes as stored - resource attributes under
       * "resource.", then the span's own - after the scrub rules and
       * pipelines: where the user an exception happened to is named, as
       * the event's own bag rarely does.
       */
      spanAttributes: JSONObject;
      serviceMetadata: TelemetryServiceMetadata;
    };
    scrubRules: Array<CompiledTraceScrubRule>;
    dbExceptions: Array<JSONObject>;
    pendingExceptionUpserts: Array<TelemetryExceptionPayload>;
  }): void {
    const { spanContext } = data;

    for (const rawException of data.rawExceptions) {
      try {
        const scrubbed: ExceptionContent =
          data.scrubRules.length > 0
            ? TraceScrubRuleService.scrubExceptionContent(
                {
                  message: rawException.message,
                  stackTrace: rawException.stackTrace,
                  exceptionType: rawException.exceptionType,
                  attributes: rawException.attributes,
                },
                data.scrubRules,
                // Its span's rules: a rule for another service leaves it as it leaves the span (#10433).
                spanContext.primaryEntityId,
              )
            : rawException;

        const message: string = scrubbed.message;
        const stackTrace: string = scrubbed.stackTrace;
        /*
         * The type as stored: scrubbed by the rules that scrub the span's
         * events, as the event's exception.type on the Span row is. The
         * fingerprints below read the type as it came (rawException), as
         * they read the message and stack trace.
         */
        const exceptionType: string = scrubbed.exceptionType ?? "";

        /*
         * Fingerprints deliberately computed on the PRE-scrub content while
         * everything STORED uses the scrubbed values: the fingerprint IS the
         * group identity, and hashing post-scrub text would re-fingerprint
         * every existing group the moment a project adds a scrub rule
         * matching its exception messages, orphaning the old rows (with
         * their resolved/archived/classification state) and restarting
         * occurrence counts from zero. A new exception whose hidden text
         * the fingerprint would hash is made under a keyed one instead, so
         * its fingerprint gives nothing a rule hid away; which one the
         * occurrence keeps is decided when the batch is stored
         * (ExceptionUtil.getOccurrenceFingerprints, #10434).
         *
         * For exactly the same reason, sessionId is NOT an input here.
         * It is a per-session value, so folding it in would give every
         * session its own exception group.
         */
        const fingerprints: OccurrenceFingerprints =
          ExceptionUtil.getOccurrenceFingerprints({
            projectId: spanContext.projectId,
            primaryEntityId: spanContext.primaryEntityId,
            arrived: {
              message: rawException.message,
              stackTrace: rawException.stackTrace,
              exceptionType: rawException.exceptionType,
            },
            stored: {
              message: message,
              stackTrace: stackTrace,
              exceptionType: exceptionType,
            },
          });

        // Extract release and environment from resource attributes
        const release: string =
          (spanContext.resourceAttributes[
            "resource.service.version"
          ] as string) || "";
        const environment: string = readDeploymentEnvironment(
          spanContext.resourceAttributes,
          { prefix: "resource." },
        );

        // Parse stack trace into structured frames
        let parsedFramesJson: string = "[]";
        if (stackTrace) {
          try {
            const parsed: ParsedStackTrace = StackTraceParser.parse(stackTrace);
            parsedFramesJson = JSON.stringify(parsed.frames);
          } catch {
            parsedFramesJson = "[]";
          }
        }

        const exceptionData: ExceptionEventPayload = {
          projectId: spanContext.projectId,
          primaryEntityId: spanContext.primaryEntityId,
          spanId: spanContext.spanId,
          traceId: spanContext.traceId,
          sessionId: spanContext.sessionId,
          // The event's own attributes first, then the span's and its resource's.
          userId: readExceptionUserId([
            scrubbed.attributes,
            spanContext.spanAttributes,
          ]),
          spanStatusCode: spanContext.spanStatusCode,
          spanName: spanContext.spanName,
          message: message,
          stackTrace: stackTrace,
          exceptionType: exceptionType,
          escaped: rawException.escaped,
          /*
           * The event's own attributes, and the install the span's resource
           * names (#9716): the event's bag never holds a resource
           * attribute, and a mobile app's crash-free installs counts the
           * installs of its crashes as it counts their sessions.
           *
           * And where it was found: a span, billed with Traces
           * (ExceptionSource, issue #6590). Written over whatever the
           * emitter's event put under the key, so only the logs ingest
           * can mark an occurrence as found in a log.
           */
          attributes: {
            ...withAppInstallationId({
              attributes: scrubbed.attributes,
              from: spanContext.spanAttributes,
            }),
            [EXCEPTION_SOURCE_ATTRIBUTE]: ExceptionSource.Span,
          },
          time: rawException.time,
          fingerprint: fingerprints.fingerprint,
          fingerprintV2: fingerprints.fingerprintV2,
          fingerprintCandidates: fingerprints.fingerprintCandidates,
          ...(fingerprints.fingerprintRekeys
            ? { fingerprintRekeys: fingerprints.fingerprintRekeys }
            : {}),
          release: release,
          environment: environment,
          parsedFrames: parsedFramesJson,
          serviceMetadata: spanContext.serviceMetadata,
        };

        data.dbExceptions.push(this.buildExceptionRow(exceptionData));

        data.pendingExceptionUpserts.push({
          fingerprint: fingerprints.fingerprint,
          fingerprintV2: fingerprints.fingerprintV2,
          fingerprintCandidates: fingerprints.fingerprintCandidates,
          ...(fingerprints.fingerprintRekeys
            ? { fingerprintRekeys: fingerprints.fingerprintRekeys }
            : {}),
          projectId: spanContext.projectId,
          primaryEntityId: spanContext.primaryEntityId,
          primaryEntityType: spanContext.serviceMetadata.primaryEntityType,
          unhandled: rawException.escaped === true,
          // The span event's own time: the group's first and last seen.
          occurredAt: rawException.time.date,
          ...(exceptionType
            ? {
                exceptionType: exceptionType,
              }
            : {}),
          ...(message
            ? {
                message: message,
              }
            : {}),
          ...(stackTrace
            ? {
                stackTrace: stackTrace,
              }
            : {}),
          ...(release
            ? {
                release: release,
              }
            : {}),
          ...(environment
            ? {
                environment: environment,
              }
            : {}),
        });
      } catch (exceptionError) {
        logger.warn(
          `Error processing span exception event: ${exceptionError instanceof Error ? exceptionError.message : String(exceptionError)}`,
        );
      }
    }
  }

  private static getSpanLinks(links: JSONArray): Array<JSONObject> {
    const spanLinks: Array<JSONObject> = [];

    if (links && Array.isArray(links)) {
      for (const link of links) {
        try {
          const linkObject: JSONObject = link as JSONObject;
          /*
           * A link's `traceState` is deliberately not stored. A linked
           * trace a browser started carries the recorder's session member
           * there, and a replay session id must live only in the sessionId
           * column, which erasure deletes by. Storing it would first need
           * parseSessionTraceState's remainingTraceState.
           */
          spanLinks.push({
            traceId: this.convertBase64ToHexSafe(
              linkObject["traceId"] as string | undefined,
            ),
            spanId: this.convertBase64ToHexSafe(
              linkObject["spanId"] as string | undefined,
            ),
            attributes: TelemetryUtil.getAttributes({
              items: (linkObject["attributes"] as JSONArray) || [],
              prefixKeysWithString: "",
            }),
          });
        } catch (linkError) {
          logger.warn(
            `Error processing span link: ${linkError instanceof Error ? linkError.message : String(linkError)}`,
          );
        }
      }
    }

    return spanLinks;
  }

  /*
   * Build a span row in exact byte-for-byte ClickHouse column order. When
   * `stamps` is provided (the no-drop-filter fast path), `_id`, `createdAt`,
   * and `retentionDate` are included directly in a single object literal,
   * avoiding a 43-field intermediate evaluation row and object spread. When
   * `stamps` is omitted, only the drop-filter-visible slice is built so
   * dropped spans never pay for ObjectID generation or retention resolution.
   */
  private static buildSpanRow(data: {
    projectIdString: string;
    primaryEntityIdString: string;
    entityKeys: Array<string>;
    scalarEntityKeys: ScalarEntityKeys;
    attributes: Dictionary<AttributeType | Array<AttributeType>>;
    attributeKeys: Array<string>;
    traceId: string;
    spanId: string;
    sessionTraceState: SessionTraceState | null;
    parentSpanId: string;
    traceState: string;
    statusCode: SpanStatus;
    statusMessage: string;
    name: string;
    kind: SpanKind;
    startTime: ParsedUnixNano;
    endTime: ParsedUnixNano;
    durationUnixNano: string;
    events: Array<JSONObject>;
    links: Array<JSONObject>;
    hasException: boolean;
    isRootSpan: boolean;
    llmFields: LlmSpanFields;
    serviceMetadata: TelemetryServiceMetadata;
    stamps?:
      | {
          id: string;
          createdAt: string;
          retentionDate: string;
        }
      | undefined;
  }): JSONObject {
    const startTimeDb: string = OneUptimeDate.toClickhouseDateTime(
      data.startTime.date,
    );
    const endTimeDb: string = OneUptimeDate.toClickhouseDateTime(
      data.endTime.date,
    );
    const sessionId: string =
      data.sessionTraceState !== null
        ? data.sessionTraceState.sessionId
        : readSessionIdFromAttributes(data.attributes);
    const entrySpan: boolean = isEntrySpan({
      isRootSpan: data.isRootSpan,
      kind: data.kind,
    });

    if (data.stamps) {
      return {
        _id: data.stamps.id,
        createdAt: data.stamps.createdAt,
        projectId: data.projectIdString,
        primaryEntityId: data.primaryEntityIdString,
        primaryEntityType: data.serviceMetadata.primaryEntityType,
        entityKeys: data.entityKeys,
        ...data.scalarEntityKeys,
        startTime: startTimeDb,
        endTime: endTimeDb,
        startTimeUnixNano: data.startTime.nano,
        endTimeUnixNano: data.endTime.nano,
        durationUnixNano: data.durationUnixNano,
        traceId: data.traceId,
        spanId: data.spanId,
        sessionId: sessionId,
        parentSpanId: data.parentSpanId,
        traceState: data.traceState || "",
        attributes: data.attributes,
        attributeKeys: data.attributeKeys,
        statusCode: Number(data.statusCode),
        statusMessage: data.statusMessage || "",
        name: data.name,
        kind: data.kind,
        events: data.events,
        links: data.links,
        hasException: data.hasException,
        isRootSpan: data.isRootSpan,
        isEntrySpan: entrySpan,
        isLlmSpan: data.llmFields.isLlmSpan,
        llmSystem: data.llmFields.llmSystem,
        llmOperation: data.llmFields.llmOperation,
        llmRequestModel: data.llmFields.llmRequestModel,
        llmResponseModel: data.llmFields.llmResponseModel,
        llmAgentName: data.llmFields.llmAgentName,
        llmToolName: data.llmFields.llmToolName,
        llmInputTokens: data.llmFields.llmInputTokens,
        llmOutputTokens: data.llmFields.llmOutputTokens,
        llmTotalTokens: data.llmFields.llmTotalTokens,
        llmCost: data.llmFields.llmCost,
        llmConversationId: data.llmFields.llmConversationId,
        llmUserId: data.llmFields.llmUserId,
        llmUserEmail: data.llmFields.llmUserEmail,
        llmTeam: data.llmFields.llmTeam,
        llmCallKind: data.llmFields.llmCallKind,
        llmIssues: data.llmFields.llmIssues,
        retentionDate: data.stamps.retentionDate,
      };
    }

    return {
      projectId: data.projectIdString,
      primaryEntityId: data.primaryEntityIdString,
      primaryEntityType: data.serviceMetadata.primaryEntityType,
      entityKeys: data.entityKeys,
      ...data.scalarEntityKeys,
      startTime: startTimeDb,
      endTime: endTimeDb,
      startTimeUnixNano: data.startTime.nano,
      endTimeUnixNano: data.endTime.nano,
      durationUnixNano: data.durationUnixNano,
      traceId: data.traceId,
      spanId: data.spanId,
      sessionId: sessionId,
      parentSpanId: data.parentSpanId,
      traceState: data.traceState || "",
      attributes: data.attributes,
      attributeKeys: data.attributeKeys,
      statusCode: Number(data.statusCode),
      statusMessage: data.statusMessage || "",
      name: data.name,
      kind: data.kind,
      events: data.events,
      links: data.links,
      hasException: data.hasException,
      isRootSpan: data.isRootSpan,
      isEntrySpan: entrySpan,
      isLlmSpan: data.llmFields.isLlmSpan,
      llmSystem: data.llmFields.llmSystem,
      llmOperation: data.llmFields.llmOperation,
      llmRequestModel: data.llmFields.llmRequestModel,
      llmResponseModel: data.llmFields.llmResponseModel,
      llmAgentName: data.llmFields.llmAgentName,
      llmToolName: data.llmFields.llmToolName,
      llmInputTokens: data.llmFields.llmInputTokens,
      llmOutputTokens: data.llmFields.llmOutputTokens,
      llmTotalTokens: data.llmFields.llmTotalTokens,
      llmCost: data.llmFields.llmCost,
      llmConversationId: data.llmFields.llmConversationId,
      llmUserId: data.llmFields.llmUserId,
      llmUserEmail: data.llmFields.llmUserEmail,
      llmTeam: data.llmFields.llmTeam,
      llmCallKind: data.llmFields.llmCallKind,
      llmIssues: data.llmFields.llmIssues,
    };
  }

  /*
   * Stamp the ingest-generated fields onto a span that survived the drop
   * filter. The spread keeps the historical field order byte-identical:
   * _id and createdAt led the old one-shot row literal, retentionDate
   * closed it, and the evaluation row carries everything in between in the
   * original sequence.
   */
  private static finalizeSpanRow(data: {
    evaluationRow: JSONObject;
    statusCode: SpanStatus;
    serviceMetadata: TelemetryServiceMetadata;
  }): JSONObject {
    const ingestionStamp: IngestionStamp = getIngestionStamp();
    const retentionDays: number = resolveTelemetryRetentionInDays({
      pillar: "traces",
      bucketKey: data.statusCode,
      serviceConfig: data.serviceMetadata.serviceRetentionConfig,
      serviceRetentionInDays: data.serviceMetadata.serviceRetentionInDays,
      projectConfig: data.serviceMetadata.projectRetentionConfig,
      projectRetentionInDays: data.serviceMetadata.projectRetentionInDays,
    });
    return {
      _id: ObjectID.generateTimeOrdered().toString(),
      createdAt: ingestionStamp.db,
      ...data.evaluationRow,
      retentionDate: getRetentionDateDb(ingestionStamp, retentionDays),
    };
  }

  private static buildExceptionRow(data: ExceptionEventPayload): JSONObject {
    const ingestionStamp: IngestionStamp = getIngestionStamp();
    const retentionDays: number = resolveTelemetryRetentionInDays({
      pillar: "traces",
      bucketKey: data.spanStatusCode,
      serviceConfig: data.serviceMetadata.serviceRetentionConfig,
      serviceRetentionInDays: data.serviceMetadata.serviceRetentionInDays,
      projectConfig: data.serviceMetadata.projectRetentionConfig,
      projectRetentionInDays: data.serviceMetadata.projectRetentionInDays,
    });
    const attributes: JSONObject = data.attributes || {};

    return {
      _id: ObjectID.generateTimeOrdered().toString(),
      createdAt: ingestionStamp.db,
      projectId: data.projectId.toString(),
      primaryEntityId: data.primaryEntityId.toString(),
      primaryEntityType: data.serviceMetadata.primaryEntityType,
      entityKeys: data.serviceMetadata.entityKeys || [],
      ...getScalarEntityKeyColumns(data.serviceMetadata),
      time: OneUptimeDate.toClickhouseDateTime(data.time.date),
      timeUnixNano: data.time.nano,
      exceptionType: data.exceptionType || "",
      stackTrace: data.stackTrace || "",
      message: data.message || "",
      spanStatusCode: Number(data.spanStatusCode),
      escaped:
        data.escaped === null || data.escaped === undefined
          ? null
          : Boolean(data.escaped),
      traceId: data.traceId || "",
      spanId: data.spanId || "",
      sessionId: data.sessionId || "",
      userId: data.userId || "",
      fingerprint: data.fingerprint,
      fingerprintV2: data.fingerprintV2,
      fingerprintCandidates: data.fingerprintCandidates,
      ...(data.fingerprintRekeys
        ? { fingerprintRekeys: data.fingerprintRekeys }
        : {}),
      spanName: data.spanName || "",
      release: data.release || "",
      environment: data.environment || "",
      parsedFrames: data.parsedFrames || "[]",
      attributes: attributes,
      attributeKeys: TelemetryUtil.getAttributeKeys(attributes),
      retentionDate: getRetentionDateDb(ingestionStamp, retentionDays),
    };
  }

  private static safeParseUnixNano(
    value: string | number | undefined,
    context: string,
  ): ParsedUnixNano {
    /*
     * An integer string - how OTLP/protobuf sends every time - is read
     * exactly: the Date, the stored nanoseconds and the ISO text come from
     * its digits (OneUptimeDate.readExactUnixNano). A float of it read them
     * up to 128 ns off, and so a span event or an exception a millisecond
     * early or late, and one just before a whole second in the second after.
     * Anything else is read as before, below.
     */
    const exact: ExactUnixNano | null = OneUptimeDate.readExactUnixNano(value);

    if (exact !== null) {
      return {
        // For durations only, and the float it always was.
        unixNano: Number.parseFloat(exact.nano),
        nano: exact.nano,
        iso: OneUptimeDate.toString(exact.date),
        date: exact.date,
      };
    }

    let numericValue: number = OneUptimeDate.getCurrentDateAsUnixNano();

    if (value !== undefined && value !== null) {
      try {
        if (typeof value === "string") {
          const parsed: number = Number.parseFloat(value);
          if (!Number.isNaN(parsed)) {
            numericValue = parsed;
          } else {
            throw new Error(`Invalid timestamp string: ${value}`);
          }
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
        numericValue = OneUptimeDate.getCurrentDateAsUnixNano();
      }
    }

    numericValue = Math.trunc(numericValue);
    const date: Date = OneUptimeDate.fromUnixNano(numericValue);
    const iso: string = OneUptimeDate.toString(date);

    return {
      unixNano: numericValue,
      nano: numericValue.toString(),
      iso: iso,
      date: date,
    };
  }

  private static calculateDurationNano(
    start: ParsedUnixNano,
    end: ParsedUnixNano,
  ): string {
    const duration: number = Math.max(
      0,
      Math.trunc(end.unixNano - start.unixNano),
    );
    return duration.toString();
  }

  /*
   * OTLP/JSON sends trace/span ids as 16/32-char hex, OTLP/protobuf as
   * base64 — Text.convertOtlpIdToHex tells them apart so hex ids are
   * never base64-decoded into garbage.
   */
  private static convertBase64ToHexSafe(value: string | undefined): string {
    return Text.convertOtlpIdToHex(value);
  }

  private static toBoolean(value: unknown): boolean | null {
    if (typeof value === "boolean") {
      return value;
    }

    if (typeof value === "string") {
      const normalized: string = value.trim().toLowerCase();
      if (normalized === "true") {
        return true;
      }
      if (normalized === "false") {
        return false;
      }
    }

    return null;
  }
}
