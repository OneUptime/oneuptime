import {
  KubernetesCostIngestJobData,
  ProbeIngestJobData,
  TelemetryIngestJobData,
  TelemetryType,
  getTelemetryIngestionBudgetSignalForTelemetryType,
  isKnownProbeIngestJobType,
  isKnownTelemetryType,
} from "../../Services/Queue/TelemetryQueueService";
import OtelLogsIngestService from "../../Services/OtelLogsIngestService";
import OtelTracesIngestService from "../../Services/OtelTracesIngestService";
import OtelMetricsIngestService from "../../Services/OtelMetricsIngestService";
import OtelProfilesIngestService from "../../Services/OtelProfilesIngestService";
import SyslogIngestService from "../../Services/SyslogIngestService";
import FluentLogsIngestService from "../../Services/FluentLogsIngestService";
import SecurityEventsIngestService from "../../Services/SecurityEventsIngestService";
import {
  processProbeFromQueue,
  processProbeBatchFromQueue,
  processIncomingEmailFromQueue,
  processSnmpTrapFromQueue,
  processNetworkDeviceWalkFromQueue,
} from "../ProbeIngest/ProcessProbeIngest";
import { processServerMonitorFromQueue } from "../ServerMonitorIngest/ProcessServerMonitorIngest";
import {
  processNetworkDevicePollFromQueue,
  processSnmpTrapBatchFromQueue,
} from "../ProbeIngest/ProcessCoalescedProbeIngest";
import KubernetesCostIngestService from "../../Services/KubernetesCostIngestService";
import {
  processIncomingRequestJobFromQueue,
  processPendingIncomingRequestsFromQueue,
} from "../IncomingRequestIngest/ProcessIncomingRequestIngest";
import { processTelemetryMonitorEvaluationFromQueue } from "../../../Workers/Jobs/TelemetryMonitor/MonitorTelemetryMonitor";
import { processMonitorSweepEvaluationFromQueue } from "../../../Workers/Utils/ProcessMonitorSweepEvaluation";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import logger from "Common/Server/Utils/Logger";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import SpanUtil from "Common/Server/Utils/Telemetry/SpanUtil";
import { QueueJob, QueueName } from "Common/Server/Infrastructure/Queue";
import QueueWorker from "Common/Server/Infrastructure/QueueWorker";
import UnknownQueueJob from "Common/Server/Infrastructure/UnknownQueueJob";
import QueueJobOutcome from "Common/Server/Infrastructure/QueueJobOutcome";
import { runWhereRowsMayBeHeld } from "Common/Server/Utils/Telemetry/FanInHoldContext";
import {
  isFanInHoldInterrupted,
  isStorageRefusal,
} from "Common/Server/Utils/Telemetry/TelemetryFanInWriter";
import TelemetryIngestLoss, {
  TelemetryIngestLossReason,
} from "Common/Server/Utils/Telemetry/TelemetryIngestLoss";
import { DisableQueueWorkers } from "Common/Server/EnvironmentConfig";
import ObjectID from "Common/Types/ObjectID";
import { isNonActionableIngestError } from "Common/Server/Utils/Monitor/NonActionableIngestError";
import {
  MONITOR_INGEST_CONCURRENCY,
  SESSION_REPLAY_WORKER_CONCURRENCY,
  TELEMETRY_CONCURRENCY,
  TELEMETRY_LOCK_DURATION_MS,
  TELEMETRY_MONITOR_EVALUATION_CONCURRENCY,
} from "../../Config";
import OtelPayloadDecoder, {
  OtelDecodedPayload,
  TelemetryBodyLargerThanDeclaredError,
  isTelemetryBodyMissing,
} from "../../Utils/OtelPayloadDecoder";
import {
  ScrubRulesUnreadableError,
  isScrubRulesUnreadable,
} from "../../Utils/ScrubRulesUnreadable";
import defaultDecodeByteBudget, {
  DEFAULT_COMPRESSED_DECODE_ESTIMATE_BYTES,
  DecodeByteLease,
  TelemetryDecodeByteBudget,
  estimateDecodedPayloadBytes,
  estimateInitialDecodeBytes,
  getDeclaredDecodeLimit,
} from "../../Utils/TelemetryDecodeByteBudget";
import TelemetryIngestionBudget from "Common/Server/Utils/Telemetry/TelemetryIngestionBudget";
import TelemetryIngestionBudgetBatchMeter from "Common/Server/Utils/Telemetry/TelemetryIngestionBudgetBatchMeter";
import TelemetryBodyStore from "../../Utils/TelemetryBodyStore";
import ProbeIngestScreenshots from "../../Utils/ProbeIngestScreenshots";
import SessionReplayChunkStore from "../../Utils/SessionReplayChunkStore";
import SessionReplayIngestService from "../../Services/SessionReplayIngestService";
import ProductAnalyticsEventIngestService from "../../Services/ProductAnalyticsEventIngestService";
import { JSONObject } from "Common/Types/JSON";
import PinServiceName from "Common/Server/Utils/Telemetry/PinServiceName";
import PinRumClientResource from "Common/Server/Utils/Telemetry/PinRumClientResource";
import {
  RUM_CLIENT_KIND_BROWSER,
  RUM_CLIENT_KIND_MOBILE,
  RumClientKind,
} from "Common/Types/Rum/RumClientKind";
import TelemetryIngestAttribution from "Common/Server/Utils/Telemetry/TelemetryIngestAttribution";
import { measureParsedTelemetryIngestBody } from "Common/Server/Utils/Telemetry/TelemetryIngestBodySize";
import { TelemetryIngestionBudgetSignal } from "Common/Types/Telemetry/TelemetryIngestionBudget";

/*
 * Enforce the ingestion key's pinned `service.name` on a decoded OTLP body,
 * in place, before anything downstream reads it.
 *
 * WHY IN THE WORKER AND NOT AT THE HTTP EDGE: the ingest endpoints never
 * decode the payload. They stash the raw bytes — routinely gzipped protobuf —
 * in Redis via TelemetryBodyStore and hand the worker a key, precisely so the
 * decode stays off the Express event loop. The first moment the payload exists
 * as JSON is the decode in resolveOtelBody below, so that is the earliest
 * point at which a service name can be rewritten at all. The pin therefore has
 * to ride on the job (TelemetryIngestJobData.pinnedServiceName) and be applied
 * here.
 *
 * WHY IT MUST HAPPEN BEFORE THE INGEST SERVICES: everything past this point
 * treats the payload as the customer's own data. `service.name` decides which
 * service a span, log or metric is filed under, and therefore what dashboards
 * chart, what telemetry monitors evaluate and what alerts fire on. A Browser
 * ingestion key is published in page source by design and must be assumed
 * scraped, so its payload has to be relabelled before any of that reads a
 * service name out of it — otherwise a scraped key can forge telemetry that
 * looks like it came from a backend service the attacker never touched.
 *
 * It is called from inside resolveOtelBody on purpose: all four OTel signals
 * resolve their body through that one function, so the control has exactly one
 * call site and a fifth signal cannot be wired up without inheriting it.
 * PinServiceName walks the resource container of all four (spans, logs,
 * metrics and profiles), so a pin means the same thing whichever signal the
 * key is used for.
 */
function applyPinnedServiceName(
  body: JSONObject,
  jobData: TelemetryIngestJobData,
): void {
  if (jobData.pinnedServiceName) {
    /*
     * PinServiceName is specified never to throw — every malformed shape it
     * meets is repaired or skipped — and it is wrapped anyway, because the
     * two blast radii here are wildly lopsided. It runs on attacker-controlled
     * JSON, and an unhandled error out of it would fail the whole job: with
     * BullMQ retries re-hitting the same payload, that is permanent loss of
     * everything else in the batch. A pin that failed to apply, by contrast,
     * is a labelling failure on ONE key, whose abuse is still bounded by the
     * origin allowlist, the per-key rate limit and the kill switch. So: log
     * loudly, never fail the job.
     */
    try {
      PinServiceName.pinInPlace(body, jobData.pinnedServiceName);
    } catch (error) {
      logger.error(
        `ProcessTelemetry: failed to pin service.name for project ${jobData.projectId}:`,
      );
      logger.error(error);
    }
  }

  /*
   * A public key's batch is its app's or its page's RUM and nothing else: a
   * Mobile key's its app's mobile RUM (issue #6457), a Browser key's its
   * page's browser RUM (issue #10539). Only what that kind of client says
   * about itself is kept on each resource, the pinned service.name among
   * them, and every resource is stamped as that kind of client
   * (PinRumClientResource), so a copied key files nothing under a host, a
   * cluster, a cloud resource, a database or a backend service. After the
   * pin, for the same reason, and wrapped for the same reason: it never
   * throws, and must not fail the job if it ever does.
   */
  const publicKeyClientKind: RumClientKind | null =
    getPublicKeyRumClientKind(jobData);

  if (publicKeyClientKind) {
    try {
      PinRumClientResource.pinInPlace(body, publicKeyClientKind);
    } catch (error) {
      logger.error(
        `ProcessTelemetry: failed to file a ${publicKeyClientKind} key's batch as ${publicKeyClientKind} RUM for project ${jobData.projectId}:`,
      );
      logger.error(error);
    }
  }
}

/*
 * Which kind of RUM client a public key's job is from, or null for any
 * other job. A Mobile key's flag is read first: the two are never both set,
 * and a Mobile key's batch must never be filed as anything but mobile.
 *
 * Exported for tests.
 */
export function getPublicKeyRumClientKind(
  jobData: Pick<TelemetryIngestJobData, "isMobileKey" | "isBrowserKey">,
): RumClientKind | null {
  if (jobData.isMobileKey) {
    return RUM_CLIENT_KIND_MOBILE;
  }

  if (jobData.isBrowserKey) {
    return RUM_CLIENT_KIND_BROWSER;
  }

  return null;
}

/*
 * Resolve the parsed JSON body for an OTel job. The HTTP enqueue
 * stashes the raw request buffer in Redis via TelemetryBodyStore
 * and only carries the `bodyKey` reference in the BullMQ job. The
 * decoder fetches the binary back out and runs the heavy
 * gunzip + protobuf decode here in the worker, off the Express
 * event loop.
 *
 * The decoded body is then run through applyPinnedServiceName, so every
 * caller gets a body that already honours the ingestion key's service-name
 * pin — see the comment there for why this is the only place in the system
 * where that pin can be applied.
 *
 * Throws if a required field is missing — that indicates a
 * producer bug in TelemetryQueueService and must not be silently
 * swallowed.
 *
 * With the decoded body's size: what a budget counts it at (the decode
 * measures it anyway: raw.length). A body counted against an ingestion
 * budget at an estimate is settled with it here.
 */
interface ResolvedOtelBody {
  body: JSONObject;
  // The body's size with its content coding undone; null when it was gone.
  decodedBytes: number | null;
}

let otelDecodeByteBudget: TelemetryDecodeByteBudget = defaultDecodeByteBudget;

export function getTelemetryDecodeByteBudget(): TelemetryDecodeByteBudget {
  return otelDecodeByteBudget;
}

export function setTelemetryDecodeByteBudgetForTesting(
  budget: TelemetryDecodeByteBudget,
): void {
  otelDecodeByteBudget = budget;
}

/*
 * Runs `fn` - the job's decode and ingest - under a decode byte lease sized
 * from what its body declared (estimateInitialDecodeBytes). `fn` is handed
 * how far the body may inflate under that lease (`maxDecodedBytes`,
 * undefined for the ceiling), which it passes to the decode (#12284).
 *
 * A coded body that inflates past the size it declared stops there, before
 * anything of the batch is ingested, and its lease goes back. It is then
 * read again from the start under a lease of the ceiling, waiting its turn
 * for it as a body with no size of its own does, and decodes - or fails -
 * exactly as it did before bodies declared a size. So a gzip body of
 * several members loses nothing, and one whose ISIZE lies is never inflated
 * past the bytes it holds a lease for.
 */
async function withOtelDecodeByteBudget(
  jobData: TelemetryIngestJobData,
  fn: (
    adjustDecodedBytes: (decodedBytes: number) => void,
    maxDecodedBytes: number | undefined,
  ) => Promise<void>,
): Promise<void> {
  const runUnderLease: (
    initialBytes: number,
    maxDecodedBytes: number | undefined,
  ) => Promise<void> = async (
    initialBytes: number,
    maxDecodedBytes: number | undefined,
  ): Promise<void> => {
    await otelDecodeByteBudget.run(
      initialBytes,
      async (lease: DecodeByteLease): Promise<void> => {
        await fn((decodedBytes: number): void => {
          lease.adjust(decodedBytes);
        }, maxDecodedBytes);
      },
    );
  };

  const declaredLimit: number | undefined = getDeclaredDecodeLimit(jobData);

  try {
    await runUnderLease(estimateInitialDecodeBytes(jobData), declaredLimit);
  } catch (error) {
    if (
      declaredLimit === undefined ||
      !(error instanceof TelemetryBodyLargerThanDeclaredError)
    ) {
      throw error;
    }

    logger.debug(
      `ProcessTelemetry: a ${jobData.type} body for project ${jobData.projectId} inflates past the ${declaredLimit} bytes it declared; reading it again under the decode ceiling.`,
    );

    await runUnderLease(DEFAULT_COMPRESSED_DECODE_ESTIMATE_BYTES, undefined);
  }
}

async function resolveOtelBody(
  jobData: TelemetryIngestJobData,
  options: {
    isFirstAttempt?: boolean | undefined;
    // Whether the batch is attributed, and so needs its size.
    isMeasured: boolean;
    // Adjusts the held decode-byte lease once the payload is inflated.
    onDecodedBytes?: ((decodedBytes: number) => void) | undefined;
    // How far the body may inflate under that lease (withOtelDecodeByteBudget).
    maxDecodedBytes?: number | undefined;
  },
): Promise<ResolvedOtelBody> {
  if (!jobData.bodyKey || !jobData.bodyFormat || !jobData.productType) {
    throw new Error(
      `ProcessTelemetry: OTel job is missing bodyKey/bodyFormat/productType (type=${jobData.type})`,
    );
  }

  const decodeInput: Parameters<typeof OtelPayloadDecoder.decodeFromQueue>[0] =
    {
      productType: jobData.productType,
      format: jobData.bodyFormat,
      encoding: jobData.bodyEncoding ?? "none",
      bodyKey: jobData.bodyKey,
      // Only when the body declared a size under the ceiling (#12284).
      ...(options.maxDecodedBytes !== undefined
        ? { maxDecodedBytes: options.maxDecodedBytes }
        : {}),
    };

  /*
   * Only a body counted against an ingestion budget, or attributed to its
   * resources, needs its inflated size measured; every other job decodes
   * exactly as it did before budgets existed. Record decoded byte volume as
   * an OTel metric either way so OneUptime's own observability sees the true
   * decompressed ingest throughput.
   */
  const signalLabel: string = String(jobData.type || "unknown").toLowerCase();

  if (!jobData.ingestionBudgetCharge && !options.isMeasured) {
    const body: JSONObject =
      await OtelPayloadDecoder.decodeFromQueue(decodeInput);

    const estimatedBytes: number = estimateDecodedPayloadBytes(body);
    options.onDecodedBytes?.(estimatedBytes);

    try {
      const attrs: Record<string, string> = {
        "telemetry.signal": signalLabel,
      };
      AppMetrics.getIngestDecodedBytesCounter().add(estimatedBytes, attrs);
      AppMetrics.getIngestDecodedSizeHistogram().record(estimatedBytes, attrs);
      SpanUtil.addAttributesToCurrentSpan({
        "telemetry.decoded_bytes": estimatedBytes,
      });
    } catch {
      // Self-observability must never break OTLP decode.
    }

    applyPinnedServiceName(body, jobData);

    return { body: body, decodedBytes: null };
  }

  const decoded: OtelDecodedPayload =
    await OtelPayloadDecoder.decodeFromQueueMeasured(decodeInput);

  const measuredOrEstimatedBytes: number =
    decoded.decodedBytes !== null
      ? decoded.decodedBytes
      : estimateDecodedPayloadBytes(decoded.body);

  options.onDecodedBytes?.(measuredOrEstimatedBytes);

  try {
    const attrs: Record<string, string> = { "telemetry.signal": signalLabel };
    AppMetrics.getIngestDecodedBytesCounter().add(
      measuredOrEstimatedBytes,
      attrs,
    );
    AppMetrics.getIngestDecodedSizeHistogram().record(
      measuredOrEstimatedBytes,
      attrs,
    );
    SpanUtil.addAttributesToCurrentSpan({
      "telemetry.decoded_bytes": measuredOrEstimatedBytes,
    });
  } catch {
    // Self-observability must never break OTLP decode.
  }

  applyPinnedServiceName(decoded.body, jobData);

  return { body: decoded.body, decodedBytes: decoded.decodedBytes };
}

/*
 * The size a batch is counted at, to share out over its resources
 * (TelemetryIngestAttribution): an OTLP/gRPC export's protobuf size, which
 * its job carries, or else its body decoded - what the request path counts
 * once it settles an estimate. null when there is no body to share.
 *
 * Exported for tests.
 */
export function getAttributedBatchBytes(data: {
  jobData: TelemetryIngestJobData;
  decodedBytes: number | null;
}): number | null {
  if (
    typeof data.jobData.ingestBytes === "number" &&
    Number.isFinite(data.jobData.ingestBytes) &&
    data.jobData.ingestBytes > 0
  ) {
    return data.jobData.ingestBytes;
  }

  return data.decodedBytes;
}

/*
 * An OTel job's body, and its attribution to the teams, labels and usage of
 * the resources it is filed under (null when its project needs none). A
 * retry drops what a used-up budget drops, but counts nothing: the first
 * attempt counted the batch - or the attempt after one that failed before
 * it counted anything (countsAttribution, #12550).
 *
 * Exported for tests.
 */
export async function resolveAttributedOtelRequest(data: {
  jobData: TelemetryIngestJobData;
  isFirstAttempt: boolean;
  // Whether this run counts the batch (countsAttributionOn): isFirstAttempt unless given.
  countsAttribution?: boolean | undefined;
  onDecodedBytes?: ((decodedBytes: number) => void) | undefined;
  maxDecodedBytes?: number | undefined;
}): Promise<{
  body: JSONObject;
  decodedBytes: number | null;
  attribution: TelemetryIngestAttribution | null;
  budgetMeter: TelemetryIngestionBudgetBatchMeter | null;
}> {
  const signal: TelemetryIngestionBudgetSignal | null =
    getTelemetryIngestionBudgetSignalForTelemetryType(data.jobData.type);

  // Two in-process set lookups: most projects need no attribution.
  const isAttributed: boolean = Boolean(
    signal &&
      data.jobData.projectId &&
      (await TelemetryIngestAttribution.isNeededFor(
        data.jobData.projectId.toString(),
      )),
  );

  const resolved: ResolvedOtelBody = await resolveOtelBody(data.jobData, {
    isFirstAttempt: data.isFirstAttempt,
    isMeasured: isAttributed,
    onDecodedBytes: data.onDecodedBytes,
    maxDecodedBytes: data.maxDecodedBytes,
  });

  const attribution: TelemetryIngestAttribution | null =
    isAttributed && signal && data.jobData.projectId
      ? await TelemetryIngestAttribution.forBatch({
          projectId: data.jobData.projectId.toString(),
          signal: signal,
          bytes: getAttributedBatchBytes({
            jobData: data.jobData,
            decodedBytes: resolved.decodedBytes,
          }),
          receivedAt: data.jobData.ingestionTimestamp
            ? new Date(data.jobData.ingestionTimestamp)
            : undefined,
          gateCharge: data.jobData.ingestionBudgetCharge ?? null,
          // A retry drops what is used up, but counts nothing again.
          isRetry: !(data.countsAttribution ?? data.isFirstAttempt),
        })
      : null;

  const hasGateChargeToSettle: boolean = Boolean(
    data.jobData.ingestionBudgetCharge &&
      (data.countsAttribution ?? data.isFirstAttempt),
  );
  const budgetMeter: TelemetryIngestionBudgetBatchMeter | null =
    hasGateChargeToSettle || attribution
      ? new TelemetryIngestionBudgetBatchMeter({
          attribution: attribution,
          reconcilesGateCharge: hasGateChargeToSettle,
        })
      : null;

  return {
    body: resolved.body,
    decodedBytes: resolved.decodedBytes,
    attribution: attribution,
    budgetMeter: budgetMeter,
  };
}

/*
 * The size a Fluent or syslog batch is shared out at (#10102): what its
 * handler carried - the request path's count, read before it reshaped the
 * body - or the count its charge carries. A job a release before this one
 * queued carries neither, and is shared out at its body as it is stored.
 * null when there is no body to share.
 *
 * Exported for tests.
 */
export function getAttributedRequestBodyBytes(
  jobData: TelemetryIngestJobData,
  // The batch: a staged job's body as read back, else its job's own.
  body: unknown = jobData.requestBody,
): number | null {
  if (
    typeof jobData.ingestBytes === "number" &&
    Number.isFinite(jobData.ingestBytes) &&
    jobData.ingestBytes > 0
  ) {
    return jobData.ingestBytes;
  }

  const counted: number | undefined =
    jobData.ingestionBudgetCharge?.countedBytes;

  if (typeof counted === "number" && Number.isFinite(counted) && counted > 0) {
    return counted;
  }

  if (!body) {
    return null;
  }

  /*
   * A staged body was measured as it was staged (#12279): the JSON it was
   * stored as is the JSON measuring it here would make, so it is not made
   * a second time.
   */
  if (
    typeof jobData.stagedBodyBytes === "number" &&
    Number.isFinite(jobData.stagedBodyBytes) &&
    jobData.stagedBodyBytes > 0
  ) {
    return jobData.stagedBodyBytes;
  }

  return measureParsedTelemetryIngestBody({ body: body }).bytes || null;
}

/*
 * A Fluent or syslog job's attribution to the teams, labels and usage of
 * the services its lines are filed under (#10102), as an OTel job's is
 * (resolveAttributedOtelRequest): null when its project needs none - two
 * in-process set lookups. A retry drops what a used-up budget drops, but
 * counts nothing: the first attempt counted the batch - or the attempt
 * after one that failed before it counted anything (countsAttribution,
 * #12550).
 *
 * Exported for tests.
 */
export async function resolveAttributedRequestBody(data: {
  jobData: TelemetryIngestJobData;
  isFirstAttempt: boolean;
  // Whether this run counts the batch (countsAttributionOn): isFirstAttempt unless given.
  countsAttribution?: boolean | undefined;
  // The batch: a staged job's body as read back, else its job's own.
  body?: unknown;
}): Promise<TelemetryIngestAttribution | null> {
  const signal: TelemetryIngestionBudgetSignal | null =
    getTelemetryIngestionBudgetSignalForTelemetryType(data.jobData.type);

  if (
    !signal ||
    !data.jobData.projectId ||
    !(await TelemetryIngestAttribution.isNeededFor(
      data.jobData.projectId.toString(),
    ))
  ) {
    return null;
  }

  return TelemetryIngestAttribution.forBatch({
    projectId: data.jobData.projectId.toString(),
    signal: signal,
    bytes: getAttributedRequestBodyBytes(
      data.jobData,
      "body" in data ? data.body : data.jobData.requestBody,
    ),
    receivedAt: data.jobData.ingestionTimestamp
      ? new Date(data.jobData.ingestionTimestamp)
      : undefined,
    gateCharge: data.jobData.ingestionBudgetCharge ?? null,
    // A retry drops what is used up, but counts nothing again.
    isRetry: !(data.countsAttribution ?? data.isFirstAttempt),
  });
}

/*
 * A staged syslog, Fluent, security events or Kubernetes cost job's batch
 * (#12279), read back from TelemetryBodyStore and handed to `process`, all
 * under the decode byte budget an OTLP job runs under: held to the size the
 * body was staged at before it is read, then to what it inflated to, until
 * it is processed. A body that is gone (its TTL elapsed) throws
 * TelemetryBodyMissingError: the batch is lost, recorded as lost and failed
 * for good, as an OTLP job's is.
 *
 * Exported for tests.
 */
export async function withStagedRequestBody(
  jobData: TelemetryIngestJobData,
  process: (body: unknown) => Promise<void>,
): Promise<void> {
  const bodyKey: string | undefined = jobData.bodyKey;

  if (!bodyKey) {
    throw new Error(
      `ProcessTelemetry: staged job is missing bodyKey (type=${jobData.type})`,
    );
  }

  await withOtelDecodeByteBudget(
    jobData,
    async (
      adjustDecodedBytes: (decodedBytes: number) => void,
    ): Promise<void> => {
      const staged: { body: unknown; decodedBytes: number } =
        await OtelPayloadDecoder.decodeJsonFromQueue({
          bodyKey: bodyKey,
          encoding: jobData.bodyEncoding ?? "none",
        });

      adjustDecodedBytes(staged.decodedBytes);

      await process(staged.body);
    },
  );
}

/*
 * A syslog, Fluent or security events batch, and a Kubernetes cost report,
 * processed as its worker case always did: `body` is the batch, staged
 * (withStagedRequestBody) or carried in the job by an earlier release.
 */
async function processSyslogBatch(data: {
  jobData: TelemetryIngestJobData;
  body: unknown;
  isFirstAttempt: boolean;
  countsAttribution: boolean;
}): Promise<void> {
  const attribution: TelemetryIngestAttribution | null =
    await resolveAttributedRequestBody({
      jobData: data.jobData,
      isFirstAttempt: data.isFirstAttempt,
      countsAttribution: data.countsAttribution,
      body: data.body,
    });
  const hasGateChargeToSettle: boolean = Boolean(
    data.jobData.ingestionBudgetCharge && data.countsAttribution,
  );
  const budgetMeter: TelemetryIngestionBudgetBatchMeter | null =
    hasGateChargeToSettle || attribution
      ? new TelemetryIngestionBudgetBatchMeter({
          attribution: attribution,
          reconcilesGateCharge: hasGateChargeToSettle,
        })
      : null;
  const mockRequest: TelemetryRequest = {
    projectId: new ObjectID(data.jobData.projectId!.toString()),
    body: data.body,
    headers: data.jobData.requestHeaders!,
    telemetryIngestAttribution: attribution,
    telemetryIngestionBudgetMeter: budgetMeter,
  } as TelemetryRequest;

  await SyslogIngestService.processSyslogFromQueue(mockRequest);

  await settleIngestionBudgetCharge({
    jobData: data.jobData,
    decodedBytes: null,
    storedBytes: budgetMeter?.hasStoredBytesMeasurement()
      ? budgetMeter.getTotalStoredBytes()
      : null,
    isFirstAttempt: data.countsAttribution,
  });
}

async function processFluentLogsBatch(data: {
  jobData: TelemetryIngestJobData;
  body: unknown;
  isFirstAttempt: boolean;
  countsAttribution: boolean;
}): Promise<void> {
  const attribution: TelemetryIngestAttribution | null =
    await resolveAttributedRequestBody({
      jobData: data.jobData,
      isFirstAttempt: data.isFirstAttempt,
      countsAttribution: data.countsAttribution,
      body: data.body,
    });
  const hasGateChargeToSettle: boolean = Boolean(
    data.jobData.ingestionBudgetCharge && data.countsAttribution,
  );
  const budgetMeter: TelemetryIngestionBudgetBatchMeter | null =
    hasGateChargeToSettle || attribution
      ? new TelemetryIngestionBudgetBatchMeter({
          attribution: attribution,
          reconcilesGateCharge: hasGateChargeToSettle,
        })
      : null;
  const mockRequest: TelemetryRequest = {
    projectId: new ObjectID(data.jobData.projectId!.toString()),
    body: data.body,
    headers: data.jobData.requestHeaders!,
    telemetryIngestAttribution: attribution,
    telemetryIngestionBudgetMeter: budgetMeter,
  } as TelemetryRequest;

  await FluentLogsIngestService.processFluentLogsFromQueue(mockRequest);

  await settleIngestionBudgetCharge({
    jobData: data.jobData,
    decodedBytes: null,
    storedBytes: budgetMeter?.hasStoredBytesMeasurement()
      ? budgetMeter.getTotalStoredBytes()
      : null,
    isFirstAttempt: data.countsAttribution,
  });
}

async function processSecurityEventsBatch(data: {
  jobData: TelemetryIngestJobData;
  body: unknown;
  isFirstAttempt: boolean;
}): Promise<void> {
  const budgetMeter: TelemetryIngestionBudgetBatchMeter | null =
    data.jobData.ingestionBudgetCharge && data.isFirstAttempt
      ? new TelemetryIngestionBudgetBatchMeter()
      : null;
  const mockRequest: TelemetryRequest = {
    projectId: new ObjectID(data.jobData.projectId!.toString()),
    body: data.body,
    headers: data.jobData.requestHeaders!,
    telemetryIngestionBudgetMeter: budgetMeter,
  } as TelemetryRequest;

  await SecurityEventsIngestService.processSecurityEventsFromQueue(mockRequest);

  await settleIngestionBudgetCharge({
    jobData: data.jobData,
    decodedBytes: null,
    storedBytes: budgetMeter?.hasStoredBytesMeasurement()
      ? budgetMeter.getTotalStoredBytes()
      : null,
    isFirstAttempt: data.isFirstAttempt,
  });
}

/*
 * A batch was counted against its ingestion budget on arrival at its wire
 * size (or declared uncompressed size for gzip/zstd). Once the worker has
 * built the ClickHouse rows, settle the difference to the actual billable
 * stored row bytes (matching TelemetryUsageBillingService /
 * TelemetryUsageIngestTracker) — or fall back to the decoded wire size when
 * stored row bytes were not measured (e.g. an unparseable payload).
 *
 * Only on the job's first attempt - a retry re-reads the same body and
 * would add the same difference again - and never when the body was gone
 * (nothing was stored). Best effort: TelemetryIngestionBudget.reconcile
 * never throws, and a lost settlement leaves the count at its arrival charge.
 *
 * Exported for tests.
 */
export async function settleIngestionBudgetCharge(data: {
  jobData: TelemetryIngestJobData;
  decodedBytes: number | null;
  storedBytes?: number | null | undefined;
  isFirstAttempt: boolean;
}): Promise<void> {
  if (!data.jobData.ingestionBudgetCharge || !data.isFirstAttempt) {
    return;
  }

  if (
    data.storedBytes !== undefined &&
    data.storedBytes !== null &&
    Number.isFinite(data.storedBytes) &&
    data.storedBytes >= 0
  ) {
    await TelemetryIngestionBudget.reconcile({
      charge: data.jobData.ingestionBudgetCharge,
      storedBytes: data.storedBytes,
    });
    return;
  }

  if (data.decodedBytes === null) {
    return;
  }

  await TelemetryIngestionBudget.reconcile({
    charge: data.jobData.ingestionBudgetCharge,
    decodedBytes: data.decodedBytes,
  });
}

/*
 * INSERTS MERGE ACROSS JOBS, FOR EVERY TELEMETRY TYPE (#11545).
 *
 * No job runs in a scope of its own. The fan-in writer (TelemetryFanInWriter)
 * gathers the submissions of every job to a table, of whatever type, and
 * inserts them as one INSERT a batch: for the low-volume signals - profiles,
 * syslog, fluent logs, security events, Kubernetes cost - as for traces,
 * logs and metrics, the reason the writer exists. One statement per job is
 * what saturated ClickHouse: 50,000 rows as 400 INSERTs took 11 to 17 times
 * the CPU of one merged INSERT (#11441). On ClickHouse 26.7, 20,000 jobs of
 * ten log rows through the writer, a hundred at a time, took 20,000 INSERTs,
 * 47 parts, 22 s of ClickHouse CPU and 36 s as a statement each; merged, 250
 * INSERTs, 4 parts, 2.2 s and 3 s.
 *
 * The low-volume types used to run inside a runWithInsertDedup scope, which
 * gave each of their submissions a "<jobId>:<table>:<chunk>" token and an
 * INSERT of its own, for ClickHouse to drop a BullMQ retry of it. Since
 * #11536 no async insert carries a token - through the Distributed table
 * OneUptime inserts into, ClickHouse dedups an async flush under its first
 * entry's token alone, and a retry under a token that had led an earlier
 * flush dropped other jobs' rows - so the scope only split their
 * statements. It is gone.
 *
 * What a retry must not do twice is kept without it:
 *   - an insert ClickHouse refuses stores none of its rows, and fails every
 *     job in its batch, so their retries store each job's rows once;
 *   - no insert carries a token, so a retry never takes another job's rows
 *     with it, merged or not;
 *   - a Kubernetes cost job skips a window whose chunk of its shipment is
 *     already stored (KubernetesCostIngestService.isWindowAlreadyIngested),
 *     so its spend is never counted twice;
 *   - a product analytics job remembers by batch id that its events landed
 *     (ProductAnalyticsEventIngestService), and a session replay chunk
 *     collapses by its key in its ReplacingMergeTree;
 *   - an ingestion budget charge is settled on the first attempt alone
 *     (isFirstAttempt below).
 * Rows an attempt did store are another matter: a job that fails on its
 * second table after its first was stored, one a stalled-job recovery runs
 * again after its acks, an insert that timed out after it landed - those
 * rows may land twice, as they may for every signal (#11441, #11536).
 */

/*
 * Whether this run of the job is its last: BullMQ fails it for good if this
 * one throws (attemptsMade counts the attempts that failed before it).
 */
export function isFinalAttemptOf(job: QueueJob): boolean {
  const attempts: number = Number(job.opts?.attempts) || 1;
  const failedBefore: number = Number(job.attemptsMade) || 0;

  return failedBefore + 1 >= attempts;
}

/*
 * Whether this run of the job counts its batch against its resources'
 * teams, labels and usage (TelemetryIngestAttribution): its first run - or,
 * when an attempt failed before it counted anything, the one after it
 * (attributionCountsOnAttempt, #12550). Never a run after a hand-back: the
 * run handed back counted it.
 */
export function countsAttributionOn(
  job: QueueJob,
  jobData: TelemetryIngestJobData | undefined,
): boolean {
  if (jobData?.wasHandedBack) {
    return false;
  }

  const countingAttempt: number =
    Number(jobData?.attributionCountsOnAttempt) || 0;

  return (Number(job.attemptsMade) || 0) === countingAttempt;
}

/*
 * What in a telemetry job this release cannot process, or null when it can
 * process all of it: a type of telemetry, or a kind of probe ingest, that a
 * newer release added. Ingest runs on the app servers and this queue on the
 * workers, so while they run different releases (a rolling upgrade, a
 * rollout that stalled) a worker gets such jobs. Failing them, as it used
 * to ("Unknown telemetry type"), lost the telemetry; they are handed back to
 * the queue for a worker of the release that queued them (#5546). A probe
 * ingest job with no kind is processed as before.
 */
export function describeUnknownTelemetryJob(
  jobData: TelemetryIngestJobData | undefined,
): string | null {
  if (!isKnownTelemetryType(jobData?.type)) {
    return `telemetry of type "${String(jobData?.type)}"`;
  }

  const probeIngestJobType: unknown = jobData?.probeIngest?.jobType;

  if (
    jobData?.type === TelemetryType.ProbeIngest &&
    probeIngestJobType !== undefined &&
    !isKnownProbeIngestJobType(probeIngestJobType)
  ) {
    return `probe ingest of kind "${String(probeIngestJobType)}"`;
  }

  return null;
}

/*
 * The queues whose jobs' rows the fan-in writer may hold while ClickHouse
 * refuses them (TelemetryFanInWriter's HOLD, DON'T DROP): the bulk
 * telemetry and session replay a 2xx promised to store. Monitoring work is
 * never held - it is judged on time or not at all.
 */
export function mayHoldRowsOf(queueName: QueueName): boolean {
  return (
    queueName === QueueName.Telemetry || queueName === QueueName.SessionReplay
  );
}

/*
 * A job handed back to its queue (its worker shutting down while its rows
 * were held) is due again this soon, for a worker that keeps running.
 */
export const HAND_BACK_DELAY_MS: number = 1000;

/*
 * While a job runs, its body's TTL is renewed this often: a job held for a
 * long time (HOLD, DON'T DROP) keeps its body for the worker that tries it
 * next, should its own stop. Far below the body's TTL; a job that finishes
 * within it - all but held ones - never renews it.
 */
export const BODY_TTL_REFRESH_INTERVAL_MS: number = 30 * 60 * 1000;

// When the job's batch reached OneUptime.
export function getReceivedAt(
  job: QueueJob,
  jobData: TelemetryIngestJobData | undefined,
): Date {
  const fromJobData: Date | null = jobData?.ingestionTimestamp
    ? new Date(jobData.ingestionTimestamp)
    : null;

  if (fromJobData && Number.isFinite(fromJobData.getTime())) {
    return fromJobData;
  }

  const queuedAtMs: number = Number(job.timestamp);

  return new Date(
    Number.isFinite(queuedAtMs) && queuedAtMs > 0 ? queuedAtMs : Date.now(),
  );
}

// Deletes the job's out-of-band body, from the store it was staged in.
async function reclaimBody(jobData: TelemetryIngestJobData): Promise<void> {
  if (!jobData?.bodyKey) {
    return;
  }

  if (jobData.type === TelemetryType.SessionReplay) {
    await SessionReplayChunkStore.deleteBody(jobData.bodyKey);
  } else {
    await TelemetryBodyStore.deleteBody(jobData.bodyKey);
  }
}

/*
 * Renews the job's body TTL while the job runs (BODY_TTL_REFRESH_INTERVAL_MS).
 * Returns what stops it. Session replay stages its chunks elsewhere, with a
 * TTL of their own.
 */
function keepBodyWhileJobRuns(jobData: TelemetryIngestJobData): () => void {
  const bodyKey: string | undefined = jobData?.bodyKey;

  if (!bodyKey || jobData.type === TelemetryType.SessionReplay) {
    return (): void => {};
  }

  const timer: ReturnType<typeof setInterval> = setInterval(() => {
    TelemetryBodyStore.refreshTtl(bodyKey);
  }, BODY_TTL_REFRESH_INTERVAL_MS);

  timer.unref?.();

  return (): void => {
    clearInterval(timer);
  };
}

/*
 * What a telemetry job that failed throws, once what its failure means is
 * done. Exported for tests.
 *
 *   - Its rows were held while ClickHouse refused them and its worker is
 *     shutting down (FanInHoldInterruptedError): the job goes back to its
 *     queue, using none of its attempts, for a worker that keeps running.
 *     It is marked so that run counts nothing a second time.
 *   - Its body was gone (TelemetryBodyMissingError): the batch is lost.
 *     Recorded (TelemetryIngestLoss) so silence-based checks do not hold it
 *     against the resources it came from, and failed for good: retrying
 *     cannot bring the body back.
 *   - It fails for good (its last attempt, or an unrecoverable error): its
 *     body is deleted rather than left in Valkey for the TTL, and when it
 *     failed because ClickHouse kept refusing its rows, or because its
 *     project's scrub rules could not be read on any try (#12550), the
 *     loss is recorded.
 *   - Anything else fails this attempt, to be tried again. One that failed
 *     because its project's scrub rules could not be read failed before it
 *     counted the batch against its resources: the next attempt counts it.
 */
export async function settleFailedTelemetryJob(data: {
  job: QueueJob;
  token?: string | undefined;
  queueName: QueueName;
  jobData: TelemetryIngestJobData;
  error: unknown;
}): Promise<unknown> {
  const { job, token, jobData, error } = data;

  if (isFanInHoldInterrupted(error) && token) {
    try {
      await job.updateData({ ...jobData, wasHandedBack: true });

      return await QueueJobOutcome.handBack({
        job: job,
        token: token,
        delayInMs: HAND_BACK_DELAY_MS,
      });
    } catch (handBackError) {
      logger.error(
        `ProcessTelemetry: could not hand job ${job.id ?? "unknown"} back to the ${data.queueName} queue; it fails this attempt instead.`,
      );
      logger.error(handBackError);
      return error;
    }
  }

  const receivedAt: Date = getReceivedAt(job, jobData);

  if (isTelemetryBodyMissing(error)) {
    TelemetryIngestLoss.record({
      receivedAt: receivedAt,
      reason: TelemetryIngestLossReason.BodyExpired,
    });

    return QueueJobOutcome.failForGood(
      error instanceof Error ? error.message : String(error),
    );
  }

  if (QueueJobOutcome.isFailedForGood(error) || isFinalAttemptOf(job)) {
    if (isStorageRefusal(error)) {
      TelemetryIngestLoss.record({
        receivedAt: receivedAt,
        reason: TelemetryIngestLossReason.StorageRefused,
      });
    }

    // Not stored without the scrub rules its project has (#12550).
    if (isScrubRulesUnreadable(error)) {
      TelemetryIngestLoss.record({
        receivedAt: receivedAt,
        reason: TelemetryIngestLossReason.ScrubRulesUnreadable,
      });
      reportScrubRulesUnreadableLoss(job, jobData, error);
    }

    await reclaimBody(jobData);

    return error;
  }

  /*
   * Failed before it counted the batch against its resources: the next
   * attempt counts it - unless this run was not the one to count it.
   */
  if (isScrubRulesUnreadable(error) && countsAttributionOn(job, jobData)) {
    try {
      await job.updateData({
        ...jobData,
        attributionCountsOnAttempt: (Number(job.attemptsMade) || 0) + 1,
      });
    } catch (updateError) {
      logger.warn(
        `ProcessTelemetry: could not mark job ${job.id ?? "unknown"} to count its batch on its next attempt; that attempt counts nothing against the batch's teams, labels and usage.`,
      );
      logger.warn(updateError);
    }
  }

  return error;
}

/*
 * A batch not stored for scrub rules no try could read (#12550): counted,
 * and logged once a minute at most, with how many more since - in an
 * outage, every batch of such a project runs out of tries.
 */
export const SCRUB_RULES_LOSS_LOG_INTERVAL_MS: number = 60 * 1000;

const scrubRulesLossLog: { loggedAt: number; notLogged: number } = {
  loggedAt: Number.NEGATIVE_INFINITY,
  notLogged: 0,
};

// Forget when the last loss was logged: for tests.
export function forgetLoggedScrubRulesLosses(): void {
  scrubRulesLossLog.loggedAt = Number.NEGATIVE_INFINITY;
  scrubRulesLossLog.notLogged = 0;
}

function reportScrubRulesUnreadableLoss(
  job: QueueJob,
  jobData: TelemetryIngestJobData,
  error: ScrubRulesUnreadableError,
): void {
  try {
    AppMetrics.getIngestRejectedCounter().add(1, {
      "telemetry.signal":
        jobData?.type === TelemetryType.Traces
          ? "traces"
          : jobData?.type === TelemetryType.SessionReplay
            ? "session-replay"
            : "logs",
      "telemetry.surface": "queue",
      reason: "scrub_rules_unreadable",
    });

    const now: number = Date.now();

    if (
      now >= scrubRulesLossLog.loggedAt &&
      now - scrubRulesLossLog.loggedAt < SCRUB_RULES_LOSS_LOG_INTERVAL_MS
    ) {
      scrubRulesLossLog.notLogged++;
      return;
    }

    const notLogged: number = scrubRulesLossLog.notLogged;

    scrubRulesLossLog.loggedAt = now;
    scrubRulesLossLog.notLogged = 0;

    logger.error(
      `ProcessTelemetry: a batch of project ${error.projectId} was not stored: its ${error.what} could not be read on any of its ${Number(job.opts?.attempts) || 1} tries, and it is never stored without them. Its body is deleted, and the loss recorded${
        notLogged > 0
          ? ` (${notLogged} more batches were not stored for their scrub rules since the last report)`
          : ""
      }.`,
    );
  } catch {
    // Reporting must never change how the job settles.
  }
}

/*
 * Shared job processor used by all four isolated telemetry-tier workers:
 *   - QueueName.Telemetry (bulk OTLP/logs/traces/metrics/profiles/syslog/
 *     fluent/security/k8s-cost/product-analytics, plus any legacy in-flight
 *     monitor/replay jobs still sitting in QueueName.Telemetry during a
 *     rolling upgrade)
 *   - QueueName.MonitorIngest (probe responses + batches, monitor tests,
 *     SNMP traps, device polls, incoming emails, server monitors, incoming
 *     requests)
 *   - QueueName.TelemetryMonitorEvaluation (scheduled telemetry monitor
 *     evaluations, #9237)
 *   - QueueName.SessionReplay (session replay chunks with native BullMQ
 *     concurrency: SESSION_REPLAY_WORKER_CONCURRENCY, eliminating in-handler
 *     slot parking)
 */
export function createTelemetryJobHandler(
  queueName: QueueName,
): (job: QueueJob, token?: string) => Promise<void> {
  return async (job: QueueJob, token?: string): Promise<void> => {
    logger.debug(
      `Processing telemetry ingestion job on ${queueName}: ${job.name}`,
    );

    const jobData: TelemetryIngestJobData = job.data as TelemetryIngestJobData;

    SpanUtil.addAttributesToCurrentSpan({
      "telemetry.type": String(jobData?.type || "unknown"),
      ...(jobData?.bodyFormat
        ? { "telemetry.body_format": jobData.bodyFormat }
        : {}),
      ...(jobData?.bodyEncoding
        ? { "telemetry.body_encoding": jobData.bodyEncoding }
        : {}),
    });

    const unknownToThisRelease: string | null =
      describeUnknownTelemetryJob(jobData);

    if (unknownToThisRelease) {
      // Its body stays in Redis for the worker that processes it.
      await UnknownQueueJob.handBack({
        job,
        token,
        queueName: queueName,
        what: unknownToThisRelease,
      });
    }

    /*
     * A retry must not settle an ingestion budget charge a second time - nor
     * a run after a hand-back, which used no attempt (wasHandedBack).
     */
    const isFirstAttempt: boolean =
      !job.attemptsMade && !jobData?.wasHandedBack;

    // Whether this run counts the batch against its resources (#12550).
    const countsAttribution: boolean = countsAttributionOn(job, jobData);

    /*
     * The job itself. Every type's fan-in submissions are merged with
     * other jobs' into one INSERT a batch (see INSERTS MERGE ACROSS JOBS
     * above). A non-actionable failure returns from it, so the body below
     * is still reclaimed.
     */
    const processJob: () => Promise<void> = async (): Promise<void> => {
      try {
        // Process based on telemetry type
        switch (jobData.type) {
          case TelemetryType.Logs: {
            await withOtelDecodeByteBudget(
              jobData,
              async (
                adjustDecodedBytes: (decodedBytes: number) => void,
                maxDecodedBytes: number | undefined,
              ): Promise<void> => {
                const otel: {
                  body: JSONObject;
                  decodedBytes: number | null;
                  attribution: TelemetryIngestAttribution | null;
                  budgetMeter: TelemetryIngestionBudgetBatchMeter | null;
                } = await resolveAttributedOtelRequest({
                  jobData: jobData,
                  isFirstAttempt: isFirstAttempt,
                  countsAttribution: countsAttribution,
                  onDecodedBytes: adjustDecodedBytes,
                  maxDecodedBytes: maxDecodedBytes,
                });
                const mockRequest: TelemetryRequest = {
                  projectId: new ObjectID(jobData.projectId!.toString()),
                  body: otel.body,
                  headers: jobData.requestHeaders!,
                  telemetryIngestAttribution: otel.attribution,
                  telemetryIngestionBudgetMeter: otel.budgetMeter,
                } as TelemetryRequest;

                await OtelLogsIngestService.processLogsFromQueue(mockRequest);

                await settleIngestionBudgetCharge({
                  jobData: jobData,
                  decodedBytes: otel.decodedBytes,
                  storedBytes: otel.budgetMeter?.hasStoredBytesMeasurement()
                    ? otel.budgetMeter.getTotalStoredBytes()
                    : null,
                  isFirstAttempt: countsAttribution,
                });
              },
            );
            logger.debug(
              `Successfully processed logs for project: ${jobData.projectId}`,
            );
            break;
          }

          case TelemetryType.Traces: {
            await withOtelDecodeByteBudget(
              jobData,
              async (
                adjustDecodedBytes: (decodedBytes: number) => void,
                maxDecodedBytes: number | undefined,
              ): Promise<void> => {
                const otel: {
                  body: JSONObject;
                  decodedBytes: number | null;
                  attribution: TelemetryIngestAttribution | null;
                  budgetMeter: TelemetryIngestionBudgetBatchMeter | null;
                } = await resolveAttributedOtelRequest({
                  jobData: jobData,
                  isFirstAttempt: isFirstAttempt,
                  countsAttribution: countsAttribution,
                  onDecodedBytes: adjustDecodedBytes,
                  maxDecodedBytes: maxDecodedBytes,
                });
                const mockRequest: TelemetryRequest = {
                  projectId: new ObjectID(jobData.projectId!.toString()),
                  body: otel.body,
                  headers: jobData.requestHeaders!,
                  telemetryIngestAttribution: otel.attribution,
                  telemetryIngestionBudgetMeter: otel.budgetMeter,
                } as TelemetryRequest;

                await OtelTracesIngestService.processTracesFromQueue(
                  mockRequest,
                );

                await settleIngestionBudgetCharge({
                  jobData: jobData,
                  decodedBytes: otel.decodedBytes,
                  storedBytes: otel.budgetMeter?.hasStoredBytesMeasurement()
                    ? otel.budgetMeter.getTotalStoredBytes()
                    : null,
                  isFirstAttempt: countsAttribution,
                });
              },
            );
            logger.debug(
              `Successfully processed traces for project: ${jobData.projectId}`,
            );
            break;
          }

          case TelemetryType.Metrics: {
            await withOtelDecodeByteBudget(
              jobData,
              async (
                adjustDecodedBytes: (decodedBytes: number) => void,
                maxDecodedBytes: number | undefined,
              ): Promise<void> => {
                const otel: {
                  body: JSONObject;
                  decodedBytes: number | null;
                  attribution: TelemetryIngestAttribution | null;
                  budgetMeter: TelemetryIngestionBudgetBatchMeter | null;
                } = await resolveAttributedOtelRequest({
                  jobData: jobData,
                  isFirstAttempt: isFirstAttempt,
                  countsAttribution: countsAttribution,
                  onDecodedBytes: adjustDecodedBytes,
                  maxDecodedBytes: maxDecodedBytes,
                });
                const mockRequest: TelemetryRequest = {
                  projectId: new ObjectID(jobData.projectId!.toString()),
                  body: otel.body,
                  headers: jobData.requestHeaders!,
                  // When the batch arrived, not when this worker got to it.
                  receivedAt: jobData.ingestionTimestamp,
                  telemetryIngestAttribution: otel.attribution,
                  telemetryIngestionBudgetMeter: otel.budgetMeter,
                } as TelemetryRequest;

                await OtelMetricsIngestService.processMetricsFromQueue(
                  mockRequest,
                );

                await settleIngestionBudgetCharge({
                  jobData: jobData,
                  decodedBytes: otel.decodedBytes,
                  storedBytes: otel.budgetMeter?.hasStoredBytesMeasurement()
                    ? otel.budgetMeter.getTotalStoredBytes()
                    : null,
                  isFirstAttempt: countsAttribution,
                });
              },
            );
            logger.debug(
              `Successfully processed metrics for project: ${jobData.projectId}`,
            );
            break;
          }

          case TelemetryType.Profiles: {
            await withOtelDecodeByteBudget(
              jobData,
              async (
                adjustDecodedBytes: (decodedBytes: number) => void,
                maxDecodedBytes: number | undefined,
              ): Promise<void> => {
                const otel: {
                  body: JSONObject;
                  decodedBytes: number | null;
                  attribution: TelemetryIngestAttribution | null;
                  budgetMeter: TelemetryIngestionBudgetBatchMeter | null;
                } = await resolveAttributedOtelRequest({
                  jobData: jobData,
                  isFirstAttempt: isFirstAttempt,
                  countsAttribution: countsAttribution,
                  onDecodedBytes: adjustDecodedBytes,
                  maxDecodedBytes: maxDecodedBytes,
                });
                const mockRequest: TelemetryRequest = {
                  projectId: new ObjectID(jobData.projectId!.toString()),
                  body: otel.body,
                  headers: jobData.requestHeaders!,
                  telemetryIngestAttribution: otel.attribution,
                  telemetryIngestionBudgetMeter: otel.budgetMeter,
                } as TelemetryRequest;

                await OtelProfilesIngestService.processProfilesFromQueue(
                  mockRequest,
                );

                await settleIngestionBudgetCharge({
                  jobData: jobData,
                  decodedBytes: otel.decodedBytes,
                  storedBytes: otel.budgetMeter?.hasStoredBytesMeasurement()
                    ? otel.budgetMeter.getTotalStoredBytes()
                    : null,
                  isFirstAttempt: countsAttribution,
                });
              },
            );
            logger.debug(
              `Successfully processed profiles for project: ${jobData.projectId}`,
            );
            break;
          }

          /*
           * Syslog, security events and Fluent: staged out of the job by
           * this release (#12279), or in the job's data by an earlier one.
           */
          case TelemetryType.SyslogStaged:
          case TelemetryType.Syslog: {
            if (jobData.type === TelemetryType.SyslogStaged) {
              await withStagedRequestBody(
                jobData,
                async (body: unknown): Promise<void> => {
                  await processSyslogBatch({
                    jobData: jobData,
                    body: body,
                    isFirstAttempt: isFirstAttempt,
                    countsAttribution: countsAttribution,
                  });
                },
              );
            } else {
              await processSyslogBatch({
                jobData: jobData,
                body: jobData.requestBody!,
                isFirstAttempt: isFirstAttempt,
                countsAttribution: countsAttribution,
              });
            }
            logger.debug(
              `Successfully processed syslog payload for project: ${jobData.projectId}`,
            );
            break;
          }

          case TelemetryType.SecurityEventsStaged:
          case TelemetryType.SecurityEvents: {
            if (jobData.type === TelemetryType.SecurityEventsStaged) {
              await withStagedRequestBody(
                jobData,
                async (body: unknown): Promise<void> => {
                  await processSecurityEventsBatch({
                    jobData: jobData,
                    body: body,
                    isFirstAttempt: isFirstAttempt,
                  });
                },
              );
            } else {
              await processSecurityEventsBatch({
                jobData: jobData,
                body: jobData.requestBody!,
                isFirstAttempt: isFirstAttempt,
              });
            }
            logger.debug(
              `Successfully processed security events for project: ${jobData.projectId}`,
            );
            break;
          }

          case TelemetryType.FluentLogsStaged:
          case TelemetryType.FluentLogs: {
            if (jobData.type === TelemetryType.FluentLogsStaged) {
              await withStagedRequestBody(
                jobData,
                async (body: unknown): Promise<void> => {
                  await processFluentLogsBatch({
                    jobData: jobData,
                    body: body,
                    isFirstAttempt: isFirstAttempt,
                    countsAttribution: countsAttribution,
                  });
                },
              );
            } else {
              await processFluentLogsBatch({
                jobData: jobData,
                body: jobData.requestBody!,
                isFirstAttempt: isFirstAttempt,
                countsAttribution: countsAttribution,
              });
            }
            logger.debug(
              `Successfully processed fluent logs for project: ${jobData.projectId}`,
            );
            break;
          }

          case TelemetryType.ProbeIngest:
            if (jobData.probeIngest) {
              /*
               * A check's screenshots wait in the job-body store, not in its
               * job: they are put back before anything reads the check
               * (ProbeIngestScreenshots, #12681).
               */
              const probeIngest: ProbeIngestJobData =
                await ProbeIngestScreenshots.putBackInJob({
                  probeIngest: jobData.probeIngest,
                  bodyKey: jobData.bodyKey,
                });

              if (probeIngest.jobType === "incoming-email") {
                await processIncomingEmailFromQueue(probeIngest);
              } else if (probeIngest.jobType === "snmp-trap") {
                await processSnmpTrapFromQueue(probeIngest);
              } else if (probeIngest.jobType === "network-device-walk") {
                await processNetworkDeviceWalkFromQueue(probeIngest);
              } else if (probeIngest.jobType === "network-device-poll") {
                // A device's newest poll (NetworkDevicePollLatestStore).
                await processNetworkDevicePollFromQueue(probeIngest);
              } else if (probeIngest.jobType === "snmp-trap-batch") {
                // A sender's waiting traps (SnmpTrapPendingStore).
                await processSnmpTrapBatchFromQueue(probeIngest);
              } else if (probeIngest.jobType === "probe-response-batch") {
                await processProbeBatchFromQueue(probeIngest);
              } else if (probeIngest.jobType === "monitor-sweep-evaluation") {
                if (probeIngest.monitorSweepEvaluation) {
                  await processMonitorSweepEvaluationFromQueue(
                    probeIngest.monitorSweepEvaluation,
                  );
                }
              } else {
                await processProbeFromQueue(probeIngest);
              }
            }
            logger.debug(`Successfully processed probe ingest job`);
            break;

          case TelemetryType.ServerMonitorIngest:
            if (jobData.serverMonitorIngest) {
              await processServerMonitorFromQueue(jobData.serverMonitorIngest);
            }
            logger.debug(`Successfully processed server monitor ingest job`);
            break;

          case TelemetryType.IncomingRequestIngest:
            if (jobData.incomingRequestIngest) {
              await processIncomingRequestJobFromQueue(
                jobData.incomingRequestIngest,
              );
            }
            logger.debug(`Successfully processed incoming request ingest job`);
            break;

          case TelemetryType.IncomingRequestPending:
            // A monitor's waiting requests (IncomingRequestPendingStore).
            if (jobData.incomingRequestPending) {
              await processPendingIncomingRequestsFromQueue(
                jobData.incomingRequestPending,
                { isFinalAttempt: isFinalAttemptOf(job) },
              );
            }
            logger.debug(`Successfully processed incoming request job`);
            break;

          case TelemetryType.TelemetryMonitorEvaluation:
            if (jobData.telemetryMonitorEvaluation) {
              await processTelemetryMonitorEvaluationFromQueue(
                jobData.telemetryMonitorEvaluation,
              );
            }
            logger.debug(
              `Successfully processed telemetry monitor evaluation job`,
            );
            break;

          case TelemetryType.KubernetesCostIngest:
            if (jobData.kubernetesCostIngest) {
              await KubernetesCostIngestService.processFromQueue(
                jobData.kubernetesCostIngest,
              );
            }
            logger.debug(`Successfully processed kubernetes cost ingest job`);
            break;

          // A report staged out of its job (#12279).
          case TelemetryType.KubernetesCostIngestStaged: {
            const kubernetesCostIngest:
              | KubernetesCostIngestJobData
              | undefined = jobData.kubernetesCostIngest;

            if (kubernetesCostIngest) {
              await withStagedRequestBody(
                jobData,
                async (body: unknown): Promise<void> => {
                  await KubernetesCostIngestService.processFromQueue({
                    ...kubernetesCostIngest,
                    costPayload: body as JSONObject,
                  });
                },
              );
            }
            logger.debug(`Successfully processed kubernetes cost ingest job`);
            break;
          }

          case TelemetryType.SessionReplay:
            if (jobData.sessionReplayIngest) {
              /*
               * Native BullMQ concurrency (SESSION_REPLAY_WORKER_CONCURRENCY)
               * on QueueName.SessionReplay bounds concurrent decode/scrub work
               * without parking inside QueueName.Telemetry worker slots (#11744).
               */
              await SessionReplayIngestService.processFromQueue(
                jobData.sessionReplayIngest,
                jobData.bodyKey,
              );
            }
            logger.debug(`Successfully processed session replay ingest job`);
            break;

          case TelemetryType.ProductAnalyticsEvents:
            if (jobData.productAnalyticsEvents) {
              await ProductAnalyticsEventIngestService.processFromQueue(
                jobData.productAnalyticsEvents,
              );
            }
            logger.debug(`Successfully processed product analytics events job`);
            break;

          default:
            throw new Error(`Unknown telemetry type: ${jobData.type}`);
        }
      } catch (error) {
        /*
         * Certain BadDataException cases are expected / non-actionable and should not fail the job.
         * These include archived and disabled monitors (explicitly, or paused by a manual incident or a
         * maintenance event), missing monitors (e.g. secret key referencing a deleted monitor), a
         * probe's result for a monitor that probe does not check, a probe's result that names
         * another probe or a job that names no probe, and a monitor test result for a test the
         * probe was not handed (each logged once, at warn, where it is refused). Retrying
         * provides no value and only creates noise.
         */
        if (isNonActionableIngestError(error)) {
          return;
        }

        /*
         * Said where it is settled (settleFailedTelemetryJob): a hand-back
         * on shutdown is no error, a lost body is logged where it is read,
         * and scrub rules that could not be read where they failed to load
         * (#12550).
         */
        if (
          isFanInHoldInterrupted(error) ||
          isTelemetryBodyMissing(error) ||
          isScrubRulesUnreadable(error)
        ) {
          throw error;
        }

        logger.error(`Error processing telemetry job on ${queueName}:`);
        logger.error(error);
        throw error;
      }
    };

    const stopKeepingBody: () => void = keepBodyWhileJobRuns(jobData);

    try {
      if (mayHoldRowsOf(queueName)) {
        await runWhereRowsMayBeHeld(processJob);
      } else {
        await processJob();
      }
    } catch (error) {
      throw await settleFailedTelemetryJob({
        job: job,
        token: token,
        queueName: queueName,
        jobData: jobData,
        error: error,
      });
    } finally {
      stopKeepingBody();
    }

    /*
     * The job succeeded (processJob re-throws on failure, so we only get here
     * on success or a deliberately-swallowed non-actionable case). The
     * out-of-band OTLP body is now fully consumed, so reclaim it — it is
     * deliberately NOT deleted at read time (see TelemetryBodyStore.readBody)
     * so a transient-failure retry can re-read it. Best-effort; the TTL
     * backstops a missed delete. Only OTel-type jobs, the syslog, Fluent,
     * security events and Kubernetes cost jobs staged as they are (#12279),
     * probe ingest jobs whose checks' screenshots are staged (#12681) and
     * session-replay jobs carry a bodyKey — and session replay stages
     * into its own keyspace with its own TTL, so it must be reclaimed
     * through its own store.
     */
    await reclaimBody(jobData);
  };
}

/*
 * Set up the dedicated workers for the isolated telemetry, monitor ingest,
 * telemetry monitor evaluation, and session replay queues (#11744, #9237).
 * Skipped in the "api" role (DISABLE_QUEUE_WORKERS=true) so heavy decode +
 * transform + ClickHouse writes run only in the worker deployment.
 */
if (DisableQueueWorkers) {
  logger.info(
    "DISABLE_QUEUE_WORKERS=true — telemetry queue consumers not registered (api role).",
  );
} else {
  const queueWorkers: Array<{ queueName: QueueName; concurrency: number }> = [
    {
      queueName: QueueName.Telemetry,
      concurrency: TELEMETRY_CONCURRENCY,
    },
    {
      queueName: QueueName.MonitorIngest,
      concurrency: MONITOR_INGEST_CONCURRENCY,
    },
    {
      queueName: QueueName.TelemetryMonitorEvaluation,
      concurrency: TELEMETRY_MONITOR_EVALUATION_CONCURRENCY,
    },
    {
      queueName: QueueName.SessionReplay,
      concurrency: SESSION_REPLAY_WORKER_CONCURRENCY,
    },
  ];

  for (const config of queueWorkers) {
    QueueWorker.getWorker(
      config.queueName,
      createTelemetryJobHandler(config.queueName),
      {
        concurrency: config.concurrency,
        lockDuration: TELEMETRY_LOCK_DURATION_MS,
        // allow a couple of stall recoveries before marking failed if genuinely stuck
        maxStalledCount: 2,
      },
    );
  }

  logger.debug(
    `Isolated telemetry workers initialized (Telemetry=${TELEMETRY_CONCURRENCY}, MonitorIngest=${MONITOR_INGEST_CONCURRENCY}, TelemetryMonitorEvaluation=${TELEMETRY_MONITOR_EVALUATION_CONCURRENCY}, SessionReplay=${SESSION_REPLAY_WORKER_CONCURRENCY})`,
  );
}
