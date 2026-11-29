import {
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
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import logger from "Common/Server/Utils/Logger";
import { QueueJob, QueueName } from "Common/Server/Infrastructure/Queue";
import { runWithInsertDedup } from "Common/Server/Services/AnalyticsDatabaseService";
import QueueWorker from "Common/Server/Infrastructure/QueueWorker";
import UnknownQueueJob from "Common/Server/Infrastructure/UnknownQueueJob";
import { DisableQueueWorkers } from "Common/Server/EnvironmentConfig";
import ObjectID from "Common/Types/ObjectID";
import { isNonActionableIngestError } from "Common/Server/Utils/Monitor/NonActionableIngestError";
import {
  SESSION_REPLAY_WORKER_CONCURRENCY,
  TELEMETRY_CONCURRENCY,
  TELEMETRY_LOCK_DURATION_MS,
} from "../../Config";
import OtelPayloadDecoder, {
  OtelDecodedPayload,
} from "../../Utils/OtelPayloadDecoder";
import TelemetryIngestionBudget from "Common/Server/Utils/Telemetry/TelemetryIngestionBudget";
import TelemetryBodyStore from "../../Utils/TelemetryBodyStore";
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

async function resolveOtelBody(
  jobData: TelemetryIngestJobData,
  options: {
    isFirstAttempt?: boolean | undefined;
    // Whether the batch is attributed, and so needs its size.
    isMeasured: boolean;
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
    };

  /*
   * Only a body counted against an ingestion budget, or attributed to its
   * resources, needs its inflated size measured; every other job decodes
   * exactly as it did before budgets existed.
   */
  if (!jobData.ingestionBudgetCharge && !options.isMeasured) {
    const body: JSONObject =
      await OtelPayloadDecoder.decodeFromQueue(decodeInput);

    applyPinnedServiceName(body, jobData);

    return { body: body, decodedBytes: null };
  }

  const decoded: OtelDecodedPayload =
    await OtelPayloadDecoder.decodeFromQueueMeasured(decodeInput);

  /*
   * Only a body counted at an estimate has a charge to settle (one counted
   * at its size says so, isExact, and reconcile leaves it).
   */
  if (jobData.ingestionBudgetCharge) {
    await settleIngestionBudgetCharge({
      jobData: jobData,
      decodedBytes: decoded.decodedBytes,
      isFirstAttempt: options.isFirstAttempt !== false,
    });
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
 * attempt counted the batch.
 *
 * Exported for tests.
 */
export async function resolveAttributedOtelRequest(data: {
  jobData: TelemetryIngestJobData;
  isFirstAttempt: boolean;
}): Promise<{
  body: JSONObject;
  attribution: TelemetryIngestAttribution | null;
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
          isRetry: !data.isFirstAttempt,
        })
      : null;

  return { body: resolved.body, attribution: attribution };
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

  if (!jobData.requestBody) {
    return null;
  }

  return (
    measureParsedTelemetryIngestBody({ body: jobData.requestBody }).bytes ||
    null
  );
}

/*
 * A Fluent or syslog job's attribution to the teams, labels and usage of
 * the services its lines are filed under (#10102), as an OTel job's is
 * (resolveAttributedOtelRequest): null when its project needs none - two
 * in-process set lookups. A retry drops what a used-up budget drops, but
 * counts nothing: the first attempt counted the batch.
 *
 * Exported for tests.
 */
export async function resolveAttributedRequestBody(data: {
  jobData: TelemetryIngestJobData;
  isFirstAttempt: boolean;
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
    bytes: getAttributedRequestBodyBytes(data.jobData),
    receivedAt: data.jobData.ingestionTimestamp
      ? new Date(data.jobData.ingestionTimestamp)
      : undefined,
    gateCharge: data.jobData.ingestionBudgetCharge ?? null,
    // A retry drops what is used up, but counts nothing again.
    isRetry: !data.isFirstAttempt,
  });
}

/*
 * A compressed OTLP/HTTP body was counted against its ingestion budget on
 * arrival at the size its own header declared (gzip's ISIZE, a zstd frame's
 * content size) or, with none, at its compressed size. Now that it is
 * inflated its real size is known: add the difference to the day it was
 * counted on, so the budget counts what was actually sent.
 *
 * Only on the job's first attempt - a retry re-reads the same body and
 * would add the same difference again - and never when the body was gone
 * (nothing was stored). Best effort: TelemetryIngestionBudget.reconcile
 * never throws, and a lost settlement leaves the count at its estimate.
 *
 * Exported for tests.
 */
export async function settleIngestionBudgetCharge(data: {
  jobData: TelemetryIngestJobData;
  decodedBytes: number | null;
  isFirstAttempt: boolean;
}): Promise<void> {
  if (
    !data.jobData.ingestionBudgetCharge ||
    data.decodedBytes === null ||
    !data.isFirstAttempt
  ) {
    return;
  }

  await TelemetryIngestionBudget.reconcile({
    charge: data.jobData.ingestionBudgetCharge,
    decodedBytes: data.decodedBytes,
  });
}

/*
 * Which telemetry types run their job inside a runWithInsertDedup scope —
 * and why the high-volume OTLP signals (traces / logs / metrics) do NOT.
 *
 * Inside the scope, every fan-in submission captures a deterministic
 * "<jobId>:<table>:<chunk>" token and TelemetryFanInWriter inserts each
 * tokened submission INDIVIDUALLY — one ClickHouse statement per submission.
 * That was meant to preserve per-job retry idempotence (a retry re-issues
 * the same tokens, for ClickHouse to drop what a prior attempt already
 * landed - which through a Distributed table it did only for a token that
 * led its flush, see below, so the tokens no longer reach ClickHouse,
 * #11536), and it pins the statement rate to the job arrival rate: a token
 * belongs to the whole INSERT, so cross-job batching
 * can never merge differently-tokened rows, and at high trace/log/metric
 * volume ClickHouse saturates on per-statement overhead (gunzip + parse +
 * async-insert bookkeeping per statement) while the merged-insert machinery
 * sits unused.
 *
 * So the high-volume signals — the reason the fan-in writer exists — run
 * OUTSIDE the scope: their submissions are untokened, and the writer merges
 * a whole flush window into ONE INSERT per table under a minted per-batch
 * token (still stable across the writer's own retries, so transient-failure
 * retries of the SAME batch never double-write).
 *
 * The accepted trade: a job that fails AFTER one of its merged inserts was
 * accepted (multi-table job failing on a later table, stalled-job recovery
 * after acks) re-processes into a differently-composed batch under the next
 * batch's token, so those rows can land twice.
 *
 * Re-checked on ClickHouse 26.7 for #11441 (App's
 * InsertDedupTokensAsyncClickhouse holds it), per-job tokens must not come
 * back, for two reasons:
 *
 *   - they would not dedup: ClickHouse leaves the token out of the key async
 *     inserts are buffered by, so jobs under tokens of their own share a
 *     flush and a part, and through the Distributed table OneUptime inserts
 *     into, a flush is deduplicated under its first entry's token alone. A
 *     retried job lands again unless its token led the flush, and a flush
 *     led by a retry of a stored token is dropped whole, other jobs' rows
 *     with it (#11536);
 *   - they would cost a statement each: 50,000 rows as 400 tokened INSERTs
 *     of 125 rows took ClickHouse 11 to 17 times the CPU of one merged
 *     INSERT (3.1 to 4.5 s against 0.27 s), and the writer 7 to 13 times as
 *     long, in four slots or one - the one-statement-per-job pattern that
 *     saturated ClickHouse.
 *
 * Profiles / syslog / fluent-logs / Kubernetes-cost still run in the scope,
 * so the fan-in writer still inserts each of their submissions on its own -
 * but no longer under its token: every fan-in insert is async, and an
 * async insert is sent without one (#11536), the hazard above. Their
 * retries may land twice, as every signal's may; merging their submissions
 * as well would spare the statements (#11545).
 *
 * The probe / server-monitor / incoming-request types (a request of its
 * own, and a monitor's waiting requests) are excluded
 * deliberately: their inserts go through shared cross-job buffers
 * (MonitorLogUtil / monitor metrics), where a flushed batch can mix
 * rows from several jobs — a retry would then reuse a token for a
 * differently-composed block and ClickHouse would drop it (tokens
 * dedup by token, not content), losing other jobs' rows.
 *
 * SessionReplay is excluded for a different reason again, and must
 * stay excluded: TelemetryFanInWriter.dispatchInsert inserts TOKENED
 * submissions individually, one statement each, so adding replay here
 * would produce one INSERT per chunk on the fattest table in the
 * system. Untokened submissions merge into one batch per flush window
 * instead. Replay gets its idempotency from the chunk table being a
 * ReplacingMergeTree keyed on (projectId, sessionId, tabId,
 * chunkIndex) plus LIMIT 1 BY chunkIndex at read time, so a
 * re-delivered chunk collapses at merge rather than double-writing.
 *
 * ProductAnalyticsEvents stays out for the replay reason: its events
 * come from every page of every session, recorded or not, so a token
 * would make one INSERT per job. Its retries are idempotent another
 * way - ProductAnalyticsEventIngestService remembers by batch id that a
 * job's events landed, so a retry never files them again - and its
 * metric points go out untokened with the other metrics.
 */
/*
 * Every fan-in telemetry signal now merges across jobs into batched
 * ClickHouse INSERTs (#11545). Since #11536 stopped sending
 * insert_deduplication_token on async inserts (to prevent Distributed
 * flush-wide drops), per-job dedup tokens no longer dedup anything on
 * ClickHouse while still forcing TelemetryFanInWriter to emit one INSERT
 * statement per job. Leaving this empty lets Profiles, Syslog, FluentLogs,
 * SecurityEvents, and KubernetesCostIngest batch across jobs alongside
 * Traces, Logs, and Metrics.
 */
const INSERT_DEDUP_TYPES: Array<TelemetryType> = [];

// Exported for tests.
export function shouldUseInsertDedup(telemetryType: TelemetryType): boolean {
  return INSERT_DEDUP_TYPES.includes(telemetryType);
}

/*
 * Per-pod cap on how many replay jobs may be DECODING AND SCRUBBING at once.
 *
 * What this does deliver: a bound on concurrent gunzip + rrweb-tree walking,
 * and therefore on the worker's peak memory and CPU from replay. Decoded
 * chunks are held resident until their insert is submitted, so without a cap
 * TELEMETRY_CONCURRENCY simultaneous replay jobs is a multi-GB ceiling.
 *
 * What this does NOT deliver, despite the obvious reading: starvation
 * protection for the other telemetry signals. The gate is applied INSIDE the
 * BullMQ job handler, so a replay job parked here is still holding one of the
 * worker's TELEMETRY_CONCURRENCY slots. With enough replay jobs at the head
 * of the queue every slot is occupied and no trace or log job is fetched.
 * Fixing that properly means a separate worker on a filtered job name, since
 * worker concurrency is the only real enforcement point; it is not what this
 * gate is.
 *
 * In-process rather than the distributed Redis Semaphore on purpose:
 * TELEMETRY_CONCURRENCY is itself a per-pod number, so a per-pod cap is the
 * right unit, and a Redis round trip per chunk would be a significant share
 * of a path whose entire budget is a few milliseconds. FIFO so a queued job
 * cannot be starved indefinitely.
 */
let sessionReplayInFlight: number = 0;
const sessionReplayWaiters: Array<() => void> = [];

async function withSessionReplaySlot(fn: () => Promise<void>): Promise<void> {
  if (sessionReplayInFlight >= SESSION_REPLAY_WORKER_CONCURRENCY) {
    /*
     * Wait for a slot to be HANDED to us. The releaser deliberately does
     * not decrement when it wakes a waiter: transferring the slot instead
     * of freeing it closes the window in which a third caller could see a
     * free slot between the wake-up and the woken job resuming, which would
     * let the cap be exceeded.
     */
    await new Promise<void>((resolve: () => void) => {
      sessionReplayWaiters.push(resolve);
    });
  } else {
    sessionReplayInFlight++;
  }

  try {
    await fn();
  } finally {
    const next: (() => void) | undefined = sessionReplayWaiters.shift();

    if (next) {
      next();
    } else {
      sessionReplayInFlight--;
    }
  }
}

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
 * Set up the unified worker for processing the telemetry queue. Skipped in
 * the "api" role (DISABLE_QUEUE_WORKERS=true) so the heavy protobuf decode +
 * per-span/log transform + ClickHouse writes run only in the dedicated
 * worker deployment, never on the API request event loop.
 */
if (DisableQueueWorkers) {
  logger.info(
    "DISABLE_QUEUE_WORKERS=true — telemetry queue consumer not registered (api role).",
  );
} else {
  QueueWorker.getWorker(
    QueueName.Telemetry,
    async (job: QueueJob, token?: string): Promise<void> => {
      logger.debug(`Processing telemetry ingestion job: ${job.name}`);

      const jobData: TelemetryIngestJobData =
        job.data as TelemetryIngestJobData;

      const unknownToThisRelease: string | null =
        describeUnknownTelemetryJob(jobData);

      if (unknownToThisRelease) {
        // Its body stays in Redis for the worker that processes it.
        await UnknownQueueJob.handBack({
          job,
          token,
          queueName: QueueName.Telemetry,
          what: unknownToThisRelease,
        });
      }

      /*
       * Whether this job's ClickHouse writes carry deterministic per-job
       * insert_deduplication_tokens (inserted one statement per submission)
       * or stay untokened so TelemetryFanInWriter merges them into fat
       * cross-job INSERTs — see the policy comment on shouldUseInsertDedup
       * above.
       */
      const useInsertDedup: boolean = shouldUseInsertDedup(jobData.type);

      // A retry must not settle an ingestion budget charge a second time.
      const isFirstAttempt: boolean = !job.attemptsMade;

      const dedupTokenBase: string = String(
        job.id ?? jobData.bodyKey ?? job.name,
      );

      const runJob: (fn: () => Promise<void>) => Promise<void> = (
        fn: () => Promise<void>,
      ): Promise<void> => {
        return useInsertDedup ? runWithInsertDedup(dedupTokenBase, fn) : fn();
      };

      await runJob(async (): Promise<void> => {
        try {
          // Process based on telemetry type
          switch (jobData.type) {
            case TelemetryType.Logs: {
              const otel: {
                body: JSONObject;
                attribution: TelemetryIngestAttribution | null;
              } = await resolveAttributedOtelRequest({
                jobData: jobData,
                isFirstAttempt: isFirstAttempt,
              });
              const mockRequest: TelemetryRequest = {
                projectId: new ObjectID(jobData.projectId!.toString()),
                body: otel.body,
                headers: jobData.requestHeaders!,
                telemetryIngestAttribution: otel.attribution,
              } as TelemetryRequest;

              await OtelLogsIngestService.processLogsFromQueue(mockRequest);
              logger.debug(
                `Successfully processed logs for project: ${jobData.projectId}`,
              );
              break;
            }

            case TelemetryType.Traces: {
              const otel: {
                body: JSONObject;
                attribution: TelemetryIngestAttribution | null;
              } = await resolveAttributedOtelRequest({
                jobData: jobData,
                isFirstAttempt: isFirstAttempt,
              });
              const mockRequest: TelemetryRequest = {
                projectId: new ObjectID(jobData.projectId!.toString()),
                body: otel.body,
                headers: jobData.requestHeaders!,
                telemetryIngestAttribution: otel.attribution,
              } as TelemetryRequest;

              await OtelTracesIngestService.processTracesFromQueue(mockRequest);
              logger.debug(
                `Successfully processed traces for project: ${jobData.projectId}`,
              );
              break;
            }

            case TelemetryType.Metrics: {
              const otel: {
                body: JSONObject;
                attribution: TelemetryIngestAttribution | null;
              } = await resolveAttributedOtelRequest({
                jobData: jobData,
                isFirstAttempt: isFirstAttempt,
              });
              const mockRequest: TelemetryRequest = {
                projectId: new ObjectID(jobData.projectId!.toString()),
                body: otel.body,
                headers: jobData.requestHeaders!,
                // When the batch arrived, not when this worker got to it.
                receivedAt: jobData.ingestionTimestamp,
                telemetryIngestAttribution: otel.attribution,
              } as TelemetryRequest;

              await OtelMetricsIngestService.processMetricsFromQueue(
                mockRequest,
              );
              logger.debug(
                `Successfully processed metrics for project: ${jobData.projectId}`,
              );
              break;
            }

            case TelemetryType.Profiles: {
              const otel: {
                body: JSONObject;
                attribution: TelemetryIngestAttribution | null;
              } = await resolveAttributedOtelRequest({
                jobData: jobData,
                isFirstAttempt: isFirstAttempt,
              });
              const mockRequest: TelemetryRequest = {
                projectId: new ObjectID(jobData.projectId!.toString()),
                body: otel.body,
                headers: jobData.requestHeaders!,
                telemetryIngestAttribution: otel.attribution,
              } as TelemetryRequest;

              await OtelProfilesIngestService.processProfilesFromQueue(
                mockRequest,
              );
              logger.debug(
                `Successfully processed profiles for project: ${jobData.projectId}`,
              );
              break;
            }

            case TelemetryType.Syslog: {
              const mockRequest: TelemetryRequest = {
                projectId: new ObjectID(jobData.projectId!.toString()),
                body: jobData.requestBody!,
                headers: jobData.requestHeaders!,
                telemetryIngestAttribution: await resolveAttributedRequestBody({
                  jobData: jobData,
                  isFirstAttempt: isFirstAttempt,
                }),
              } as TelemetryRequest;

              await SyslogIngestService.processSyslogFromQueue(mockRequest);
              logger.debug(
                `Successfully processed syslog payload for project: ${jobData.projectId}`,
              );
              break;
            }

            case TelemetryType.SecurityEvents: {
              const mockRequest: TelemetryRequest = {
                projectId: new ObjectID(jobData.projectId!.toString()),
                body: jobData.requestBody!,
                headers: jobData.requestHeaders!,
              } as TelemetryRequest;

              await SecurityEventsIngestService.processSecurityEventsFromQueue(
                mockRequest,
              );
              logger.debug(
                `Successfully processed security events for project: ${jobData.projectId}`,
              );
              break;
            }

            case TelemetryType.FluentLogs: {
              const mockRequest: TelemetryRequest = {
                projectId: new ObjectID(jobData.projectId!.toString()),
                body: jobData.requestBody!,
                headers: jobData.requestHeaders!,
                telemetryIngestAttribution: await resolveAttributedRequestBody({
                  jobData: jobData,
                  isFirstAttempt: isFirstAttempt,
                }),
              } as TelemetryRequest;

              await FluentLogsIngestService.processFluentLogsFromQueue(
                mockRequest,
              );
              logger.debug(
                `Successfully processed fluent logs for project: ${jobData.projectId}`,
              );
              break;
            }

            case TelemetryType.ProbeIngest:
              if (jobData.probeIngest) {
                if (jobData.probeIngest.jobType === "incoming-email") {
                  await processIncomingEmailFromQueue(jobData.probeIngest);
                } else if (jobData.probeIngest.jobType === "snmp-trap") {
                  await processSnmpTrapFromQueue(jobData.probeIngest);
                } else if (
                  jobData.probeIngest.jobType === "network-device-walk"
                ) {
                  await processNetworkDeviceWalkFromQueue(jobData.probeIngest);
                } else if (
                  jobData.probeIngest.jobType === "network-device-poll"
                ) {
                  // A device's newest poll (NetworkDevicePollLatestStore).
                  await processNetworkDevicePollFromQueue(jobData.probeIngest);
                } else if (jobData.probeIngest.jobType === "snmp-trap-batch") {
                  // A sender's waiting traps (SnmpTrapPendingStore).
                  await processSnmpTrapBatchFromQueue(jobData.probeIngest);
                } else {
                  await processProbeFromQueue(jobData.probeIngest);
                }
              }
              logger.debug(`Successfully processed probe ingest job`);
              break;

            case TelemetryType.ServerMonitorIngest:
              if (jobData.serverMonitorIngest) {
                await processServerMonitorFromQueue(
                  jobData.serverMonitorIngest,
                );
              }
              logger.debug(`Successfully processed server monitor ingest job`);
              break;

            case TelemetryType.IncomingRequestIngest:
              if (jobData.incomingRequestIngest) {
                await processIncomingRequestJobFromQueue(
                  jobData.incomingRequestIngest,
                );
              }
              logger.debug(
                `Successfully processed incoming request ingest job`,
              );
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

            case TelemetryType.SessionReplay:
              if (jobData.sessionReplayIngest) {
                /*
                 * Held behind the per-pod replay slot gate, which bounds how
                 * many chunks are being decoded and scrubbed at once and so
                 * bounds the worker's peak memory. It does not free the
                 * BullMQ slot while waiting - see withSessionReplaySlot.
                 */
                await withSessionReplaySlot(async (): Promise<void> => {
                  await SessionReplayIngestService.processFromQueue(
                    jobData.sessionReplayIngest!,
                    jobData.bodyKey,
                  );
                });
              }
              logger.debug(`Successfully processed session replay ingest job`);
              break;

            case TelemetryType.ProductAnalyticsEvents:
              if (jobData.productAnalyticsEvents) {
                await ProductAnalyticsEventIngestService.processFromQueue(
                  jobData.productAnalyticsEvents,
                );
              }
              logger.debug(
                `Successfully processed product analytics events job`,
              );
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

          logger.error(`Error processing telemetry job:`);
          logger.error(error);
          throw error;
        }
      });

      /*
       * The job succeeded (runJob re-throws on failure, so we only get here
       * on success or a deliberately-swallowed non-actionable case). The
       * out-of-band OTLP body is now fully consumed, so reclaim it — it is
       * deliberately NOT deleted at read time (see TelemetryBodyStore.readBody)
       * so a transient-failure retry can re-read it. Best-effort; the TTL
       * backstops a missed delete. Only OTel-type and session-replay jobs
       * carry a bodyKey — and session replay stages into its own keyspace
       * with its own TTL, so it must be reclaimed through its own store.
       */
      if (jobData.bodyKey) {
        if (jobData.type === TelemetryType.SessionReplay) {
          await SessionReplayChunkStore.deleteBody(jobData.bodyKey);
        } else {
          await TelemetryBodyStore.deleteBody(jobData.bodyKey);
        }
      }
    },
    {
      concurrency: TELEMETRY_CONCURRENCY,
      lockDuration: TELEMETRY_LOCK_DURATION_MS,
      // allow a couple of stall recoveries before marking failed if genuinely stuck
      maxStalledCount: 2,
    },
  );

  logger.debug("Unified telemetry worker initialized");
}
