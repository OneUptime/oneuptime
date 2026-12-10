import { QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS } from "Common/Server/Infrastructure/QueueUnavailable";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import { getTelemetryIngestionBudgetSignalForSurface } from "Common/Server/Utils/Telemetry/TelemetryIngestionBudgetHttp";
import TelemetryIngestRefusalRecorder from "Common/Server/Utils/Telemetry/TelemetryIngestRefusalRecorder";
import TelemetryIngestShedding, {
  TelemetryIngestShedError,
} from "Common/Server/Utils/Telemetry/TelemetryIngestShedding";
import logger, {
  getLogAttributesFromRequest,
  type RequestLike,
} from "Common/Server/Utils/Logger";
import ServiceUnavailableException from "Common/Types/Exception/ServiceUnavailableException";
import { JSONObject } from "Common/Types/JSON";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import {
  TelemetryIngestionBudgetRefusal,
  TelemetryIngestionBudgetSignal,
} from "Common/Types/Telemetry/TelemetryIngestionBudget";
import {
  QUEUE_REFUSAL_SURFACE_FOR_SIGNAL,
  getTelemetryIngestRefusalReasonForBudget,
} from "Common/Types/Telemetry/TelemetryIngestRefusal";
import TelemetryIngestSurface from "Common/Types/Telemetry/TelemetryIngestSurface";
import { CompatibleQueueUnavailableError } from "../Utils/Compatible/CompatibleIngestFailure";
import CompatibleOtlpBatches, {
  CompatibleIngestBytes,
  CompatibleOtlpBatch,
  CompatibleResourceKey,
  CompatibleSignal,
} from "../Utils/Compatible/CompatibleOtlpBatch";
import CompatibleTranslation, {
  CompatibleStagedSignal,
} from "../Utils/Compatible/CompatibleTranslation";
import TelemetryQueueService from "./Queue/TelemetryQueueService";

/*
 * QUEUEING WHAT A COMPATIBLE ENDPOINT WAS SENT.
 *
 * Each compatible endpoint (Prometheus remote write, Loki, Splunk HEC,
 * Datadog, Sentry) turns its request into up to four OTLP export requests
 * in OTLP's JSON encoding - logs, metrics, traces, profiles - and hands
 * them here. Each non-empty one is queued as its own job, exactly as an
 * OTLP/HTTP export of that signal is (TelemetryQueueService), so the worker
 * cannot tell them apart from what an OpenTelemetry SDK sends.
 *
 * They come staged: serialized as the OTLP JSON the worker parses, and
 * compressed with zstd, which the worker undoes as it undoes an OTLP/HTTP
 * export's - by a translation thread (CompatibleTranslation), so the
 * request thread only stores and queues them (#12278).
 *
 * INGESTION BUDGETS
 *
 * A surface that only ever carries one signal (remote write: metrics;
 * Loki: logs) is checked against that signal's budget at the door
 * (TelemetryIngestionBudgetHttp's DEFERRED_BODY_SURFACES), and its job
 * carries the pending charge the queue settles at the size it stores. A
 * surface that can carry several (a HEC batch of logs and metric events, a
 * Sentry envelope of an error and its logs) is not: each job is counted
 * against its own signal's budget as it is queued, and one over a used-up
 * budget is dropped there. A job of another signal than the door checked
 * never takes the door's charge.
 *
 * A budget counts a request at the size of its body decompressed, as it
 * counts an OTLP export - not at the size of the OTLP JSON it becomes,
 * which can be several times larger. An endpoint hands that size in
 * (ingestBytes): the request's, which the signals it is queued as share in
 * proportion to the records each became (a request of one signal is
 * counted at all of it), or each signal's own, where the endpoint knows
 * which bytes became what (a Sentry envelope's items). Each job is counted
 * at its share - the door's charge settled at it, or its own budget
 * checked with it - and carries it for the worker to share out over the
 * batch's services, teams and labels (TelemetryIngestAttribution), so every
 * budget counts the same bytes, and a request is counted once in all. A
 * job the endpoint gave no size for is counted at its OTLP JSON - carried
 * the same way, since the body it is stored with is that JSON compressed.
 *
 * WHILE ONEUPTIME CATCHES UP
 *
 * A project far ahead of the workers, or a queue nearly full for everyone
 * (TelemetryIngestShedding): the ingest guard refuses a request before its
 * body is read when every signal its route may carry is refused. One read
 * because it might carry something taken is asked about here, every
 * signal it became before the first is queued, and refused whole -
 * TelemetryIngestShedError, which each endpoint answers with a Retry-After
 * - when any is refused (#12291). So a sender told to send it again sends
 * all of it, and nothing of it is queued twice: its jobs are marked as
 * asked about (telemetryIngestShedDecided), and the queue does not ask
 * again. Counted against the key under that signal, as the guard counts
 * what it refuses, and logged as no error: the flood is logged once, where
 * it is decided.
 */

export type {
  CompatibleIngestBytes,
  CompatibleOtlpBatch,
  CompatibleSignalBytes,
} from "../Utils/Compatible/CompatibleOtlpBatch";

export interface CompatibleEnqueueResult {
  queuedLogs: boolean;
  queuedMetrics: boolean;
  queuedTraces: boolean;
  queuedProfiles: boolean;
}

const PRODUCT_TYPE_BY_SIGNAL: Record<CompatibleSignal, ProductType> = {
  logs: ProductType.Logs,
  metrics: ProductType.Metrics,
  traces: ProductType.Traces,
  profiles: ProductType.Profiles,
};

// The signal TelemetryIngestShedding counts each job's batches under.
const SHEDDING_SIGNAL_BY_SIGNAL: Record<
  CompatibleSignal,
  TelemetryIngestionBudgetSignal
> = {
  logs: ProductType.Logs,
  metrics: ProductType.Metrics,
  traces: ProductType.Traces,
  profiles: ProductType.Profiles,
};

export default class CompatibleIngestService {
  // Whether an export request holds anything: a non-empty resource list.
  public static hasContent(
    payload: JSONObject | null | undefined,
    resourceKey: CompatibleResourceKey,
  ): payload is JSONObject {
    return CompatibleOtlpBatches.hasContent(payload, resourceKey);
  }

  /*
   * How many records an export request holds: log records, metric
   * datapoints, spans or profiles. Only array lengths are read.
   */
  public static recordCount(
    payload: JSONObject,
    resourceKey: CompatibleResourceKey,
  ): number {
    return CompatibleOtlpBatches.recordCount(payload, resourceKey);
  }

  /*
   * Each job's share of the request's bytes, in the jobs' order. Given the
   * request's size, it is shared in proportion to their records - at least
   * one each, so no job is counted at nothing - the remainder going to the
   * largest fractions, so the shares add up to the size exactly. Given each
   * signal's own, each job takes its signal's. undefined where a job has
   * none: it is counted at the OTLP JSON it is queued as.
   */
  public static shareIngestBytes(
    jobs: ReadonlyArray<{ signal: CompatibleSignal; records: number }>,
    ingestBytes: CompatibleIngestBytes | undefined,
  ): Array<number | undefined> {
    if (ingestBytes && typeof ingestBytes === "object") {
      return jobs.map(
        (job: { signal: CompatibleSignal }): number | undefined => {
          const bytes: number | undefined = ingestBytes[job.signal];

          return CompatibleIngestService.isSize(bytes)
            ? Math.floor(bytes)
            : undefined;
        },
      );
    }

    if (!CompatibleIngestService.isSize(ingestBytes)) {
      return jobs.map((): undefined => {
        return undefined;
      });
    }

    const total: number = Math.floor(ingestBytes);
    const weights: Array<number> = jobs.map(
      (job: { records: number }): number => {
        return Math.max(1, job.records);
      },
    );
    const weightSum: number = weights.reduce(
      (sum: number, weight: number): number => {
        return sum + weight;
      },
      0,
    );
    const exact: Array<number> = weights.map((weight: number): number => {
      return (total * weight) / weightSum;
    });
    const shares: Array<number> = exact.map((share: number): number => {
      return Math.floor(share);
    });
    let remainder: number =
      total -
      shares.reduce((sum: number, share: number): number => {
        return sum + share;
      }, 0);

    // Largest fractions first; a tie goes to the earlier job.
    const order: Array<number> = shares
      .map((_share: number, index: number): number => {
        return index;
      })
      .sort((a: number, b: number): number => {
        return exact[b]! - shares[b]! - (exact[a]! - shares[a]!) || a - b;
      });

    for (const index of order) {
      if (remainder <= 0) {
        break;
      }

      shares[index] = shares[index]! + 1;
      remainder--;
    }

    return shares;
  }

  /*
   * Queues each signal the batch holds, staged here, on the calling thread
   * (the endpoints stage theirs in a translation thread: enqueueStaged).
   * Throws CompatibleQueueUnavailableError when the queue cannot take one,
   * for the endpoint to answer as its protocol says a sender should retry
   * (a 503).
   */
  public static async enqueue(data: {
    req: TelemetryRequest;
    surface: TelemetryIngestSurface;
    batch: CompatibleOtlpBatch;
    /*
     * The request's body decompressed, in bytes - shared out over its jobs
     * by their records - or each signal's own: what each job is counted at.
     * Absent, a job is counted at the size of the OTLP JSON it is queued as.
     */
    ingestBytes?: CompatibleIngestBytes | undefined;
  }): Promise<CompatibleEnqueueResult> {
    return await CompatibleIngestService.enqueueStaged({
      req: data.req,
      surface: data.surface,
      signals: CompatibleTranslation.stageBatch(data.batch),
      ingestBytes: data.ingestBytes,
    });
  }

  /*
   * Queues each staged signal (CompatibleTranslation.stageBatch: the
   * non-empty ones, logs, metrics, traces, profiles). Throws
   * CompatibleQueueUnavailableError when the queue cannot take one, and
   * TelemetryIngestShedError, before queuing any, while one is refused
   * (WHILE ONEUPTIME CATCHES UP, above).
   */
  public static async enqueueStaged(data: {
    req: TelemetryRequest;
    surface: TelemetryIngestSurface;
    signals: ReadonlyArray<CompatibleStagedSignal>;
    // As enqueue's.
    ingestBytes?: CompatibleIngestBytes | undefined;
  }): Promise<CompatibleEnqueueResult> {
    const req: TelemetryRequest = data.req;
    const doorSignal: TelemetryIngestionBudgetSignal | null =
      getTelemetryIngestionBudgetSignalForSurface(data.surface);

    const result: CompatibleEnqueueResult = {
      queuedLogs: false,
      queuedMetrics: false,
      queuedTraces: false,
      queuedProfiles: false,
    };

    const jobs: ReadonlyArray<CompatibleStagedSignal> = data.signals;

    const doorCharge: TelemetryRequest["telemetryIngestionBudgetCharge"] =
      req.telemetryIngestionBudgetCharge;

    // Records are counted only when a size is to be shared between jobs.
    const isShared: boolean =
      typeof data.ingestBytes === "number" && jobs.length > 1;
    const shares: Array<number | undefined> =
      CompatibleIngestService.shareIngestBytes(
        jobs.map(
          (
            job: CompatibleStagedSignal,
          ): {
            signal: CompatibleSignal;
            records: number;
          } => {
            return {
              signal: job.signal,
              records: isShared ? job.records : 0,
            };
          },
        ),
        data.ingestBytes,
      );

    CompatibleIngestService.refuseWhileShed(req, jobs);

    // The body is queued as OTLP JSON.
    req.headers["content-type"] = "application/json";

    // Asked about above: the queue does not ask again (telemetryIngestShedDecided).
    req.telemetryIngestShedDecided = true;

    try {
      await CompatibleIngestService.enqueueJobs({
        req: req,
        surface: data.surface,
        jobs: jobs,
        shares: shares,
        doorSignal: doorSignal,
        doorCharge: doorCharge,
        result: result,
      });
    } finally {
      delete req.telemetryIngestShedDecided;
    }

    req.body = null;
    delete req.telemetryIngestBytes;
    delete req.headers["content-encoding"];

    return result;
  }

  /*
   * Refuses the request, before any of it is queued, while any signal it
   * became is refused (WHILE ONEUPTIME CATCHES UP, above): the first such
   * signal's refusal, counted against the key under that signal.
   */
  private static refuseWhileShed(
    req: TelemetryRequest,
    jobs: ReadonlyArray<CompatibleStagedSignal>,
  ): void {
    for (const job of jobs) {
      const signal: TelemetryIngestionBudgetSignal =
        SHEDDING_SIGNAL_BY_SIGNAL[job.signal];
      const refusal: TelemetryIngestionBudgetRefusal | null =
        TelemetryIngestShedding.getRefusal({
          projectId: req.projectId,
          signal: signal,
        });

      if (!refusal) {
        continue;
      }

      const policy: TelemetryRequest["ingestionKeyPolicy"] | undefined =
        req.ingestionKeyPolicy;

      if (policy) {
        TelemetryIngestRefusalRecorder.record({
          projectId: policy.projectId,
          ingestionKeyId: policy.ingestionKeyId,
          reason: getTelemetryIngestRefusalReasonForBudget(refusal),
          surface: QUEUE_REFUSAL_SURFACE_FOR_SIGNAL[signal],
        });
      }

      throw new TelemetryIngestShedError(refusal);
    }
  }

  private static async enqueueJobs(data: {
    req: TelemetryRequest;
    surface: TelemetryIngestSurface;
    jobs: ReadonlyArray<CompatibleStagedSignal>;
    shares: Array<number | undefined>;
    doorSignal: TelemetryIngestionBudgetSignal | null;
    doorCharge: TelemetryRequest["telemetryIngestionBudgetCharge"];
    result: CompatibleEnqueueResult;
  }): Promise<void> {
    const req: TelemetryRequest = data.req;
    const doorSignal: TelemetryIngestionBudgetSignal | null = data.doorSignal;
    const doorCharge: TelemetryRequest["telemetryIngestionBudgetCharge"] =
      data.doorCharge;
    const result: CompatibleEnqueueResult = data.result;
    let isDoorChargeTaken: boolean = false;

    for (const [index, job] of data.jobs.entries()) {
      const productType: ProductType = PRODUCT_TYPE_BY_SIGNAL[job.signal];
      const takesDoorCharge: boolean =
        !isDoorChargeTaken &&
        doorSignal !== null &&
        (productType as string) === (doorSignal as string);

      /*
       * Absent, not null: null tells the queue a gate already decided this
       * job and counted nothing, absent that none did - so a job the door
       * did not check is counted against its own signal now.
       */
      if (takesDoorCharge && doorCharge !== undefined) {
        req.telemetryIngestionBudgetCharge = doorCharge;
      } else {
        delete req.telemetryIngestionBudgetCharge;
      }

      /*
       * Its share of the request, or its OTLP JSON: the size its body
       * decodes to, which the queue cannot read off the compressed body.
       */
      const share: number | undefined = data.shares[index];
      req.telemetryIngestBytes = share !== undefined ? share : job.jsonBytes;

      if (takesDoorCharge) {
        isDoorChargeTaken = true;
      }

      // The coding the worker undoes: zstd, or none.
      if (job.encoding === "zstd") {
        req.headers["content-encoding"] = "zstd";
      } else {
        delete req.headers["content-encoding"];
      }

      req.body = job.body;
      req.productType = productType;

      try {
        await CompatibleIngestService.enqueueSignal(job.signal, req);
      } catch (error) {
        // Refused while OneUptime catches up: the endpoint answers it, unlogged.
        if (error instanceof TelemetryIngestShedError) {
          throw error;
        }

        logger.error(
          `Compatible ingest (${data.surface}): could not queue ${productType}`,
          getLogAttributesFromRequest(req as RequestLike),
        );
        logger.error(error, getLogAttributesFromRequest(req as RequestLike));
        const retryAfterSeconds: number =
          error instanceof ServiceUnavailableException &&
          typeof error.retryAfterSeconds === "number" &&
          Number.isFinite(error.retryAfterSeconds) &&
          error.retryAfterSeconds > 0
            ? error.retryAfterSeconds
            : QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS;
        throw new CompatibleQueueUnavailableError(retryAfterSeconds);
      }

      if (productType === ProductType.Logs) {
        result.queuedLogs = true;
      } else if (productType === ProductType.Metrics) {
        result.queuedMetrics = true;
      } else if (productType === ProductType.Profiles) {
        result.queuedProfiles = true;
      } else {
        result.queuedTraces = true;
      }
    }
  }

  private static async enqueueSignal(
    signal: CompatibleSignal,
    req: TelemetryRequest,
  ): Promise<void> {
    switch (signal) {
      case "logs":
        return await TelemetryQueueService.addLogIngestJob(req);
      case "metrics":
        return await TelemetryQueueService.addMetricIngestJob(req);
      case "traces":
        return await TelemetryQueueService.addTraceIngestJob(req);
      case "profiles":
        return await TelemetryQueueService.addProfileIngestJob(req);
    }
  }

  private static isSize(value: unknown): value is number {
    return typeof value === "number" && Number.isFinite(value) && value >= 0;
  }
}
