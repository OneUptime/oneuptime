import logger from "../Logger";
import Sleep from "../../../Types/Sleep";
import { writeOwnValue } from "../../../Utils/LookupTable";
import UUID from "../../../Utils/UUID";
import { JSONObject } from "../../../Types/JSON";
import GracefulShutdown, { ShutdownPriority } from "../GracefulShutdown";
import Telemetry from "../Telemetry";
import AppMetrics from "./AppMetrics";
import TelemetryContext from "./TelemetryContext";
import {
  COMPONENT_ATTRIBUTE_KEY,
  TelemetryComponent,
  UNIT_OF_WORK_ATTRIBUTE_KEY,
  UnitOfWork,
} from "../../../Types/Telemetry/UnitOfWork";
import TelemetryInsertBackpressure from "./TelemetryInsertBackpressure";
import TelemetryInsertRefusals from "./TelemetryInsertRefusals";
import {
  MERGEABLE_MAX_PARTITIONS,
  RowsPartition,
  getRowsPartition,
  sliceRowsByPartition,
} from "./TelemetryInsertPartitions";
import { mayRowsBeHeld } from "./FanInHoldContext";
import TelemetryMilestones, {
  PendingTelemetryMilestones,
} from "../Activation/TelemetryMilestones";
import JsonEachRowBody, {
  JsonEachRowLines,
} from "../AnalyticsDatabase/JsonEachRowBody";
import JsonCompactEachRowBody, {
  InsertLines,
  JsonCompactEachRowLines,
  isJsonCompactEachRowLines,
} from "../AnalyticsDatabase/JsonCompactEachRowBody";
import { ClickHouseError, type ClickHouseSettings } from "@clickhouse/client";
import OpenTelemetryAPI, {
  Link,
  ROOT_CONTEXT,
  Span,
  SpanStatusCode,
} from "@opentelemetry/api";

/*
 * Re-exported so App-side code (which does not depend on @clickhouse/client
 * directly) can type fan-in submissions.
 */
export { type ClickHouseSettings } from "@clickhouse/client";

/*
 * Fan-in writer: the single funnel between the telemetry ingest workers and
 * ClickHouse.
 *
 * Problem it solves: each worker job used to insert its own row batches
 * directly, so fleet-wide concurrent-query demand scaled as
 * (pods × TELEMETRY_CONCURRENCY) and overran ClickHouse's
 * max_concurrent_queries once the worker fleet scaled out ("Too many
 * simultaneous queries. Maximum: 1000"). ClickHouse wants few fat inserts,
 * not thousands of thin concurrent ones.
 *
 * This component accumulates rows per table ACROSS jobs and flushes them as
 * large combined inserts through a small per-pod semaphore, so ClickHouse
 * sees (pods × maxConcurrentInserts) queries regardless of job concurrency.
 *
 * When a table is inserted: once its rows reach maxBatchRows; once
 * flushAtSubmissions submissions wait in the writer (then every table, each
 * as an insert slot is free for it); else once its first row has waited
 * maxWaitMs. Jobs wait for their rows' insert (below), holding their worker
 * slots: with only the maxWaitMs window, one App finished no more than ~22
 * OTLP batches a second at TELEMETRY_CONCURRENCY 100, its CPU half idle
 * (#6086).
 *
 * Delivery semantics — ack-after-accept:
 * - submit() resolves with a `flushed` promise that settles only when
 *   ClickHouse has ACCEPTED the rows (or the insert definitively failed).
 *   What "accepted" means follows TELEMETRY_WAIT_FOR_ASYNC_INSERT
 *   (AnalyticsDatabaseService.shouldWaitForAsyncInsert): by default the
 *   ack waits for ClickHouse to write the rows' async-insert buffer to
 *   disk, so a write it refuses fails the insert and is retried; set to
 *   false, the ack comes once the rows are in the buffer (fire-and-forget —
 *   flush errors surface only server-side and a crash before flush loses
 *   the buffer). Either way jobs await it before completing, so BullMQ
 *   retries any payload ClickHouse never accepted.
 * - An insert ClickHouse keeps refusing for overload, or cannot reach, is
 *   held rather than failed when a telemetry job submitted it (HOLD, DON'T
 *   DROP, below): its ack waits until ClickHouse takes it.
 * - Every job's submissions to a table are merged into one insert a batch,
 *   under a minted per-batch token reused only across the writer's own
 *   in-place retries of it - whatever kind of telemetry the job is
 *   (ProcessTelemetry, #11545). A submission that names a token of its own
 *   - the writer tier's, which hands on the token each worker's group came
 *   with - is inserted on its own under it.
 * - The tokens group and label the inserts - and ride the transport's hop
 *   to the writer tier - but ClickHouse never sees them: every insert here
 *   is async, and an async insert is sent without its token (#11536).
 *   Through the Distributed table OneUptime inserts into, a token on an
 *   async insert dedups a whole flush under its first entry's token, so a
 *   retry that led a later flush would drop every other group's rows in
 *   it. Without one, a retry after an ambiguous failure (its rows had
 *   landed) lands twice - the trade every signal accepts - and never takes
 *   anyone else's rows with it.
 * - A submission is never split across batches, so an insert failure
 *   rejects exactly the submissions it contains and nothing else.
 *
 * Backpressure: awaiting submit() blocks while (buffered + in-flight) rows
 * are at maxPendingRows, bounding per-pod memory; the retry loop holds its
 * insert slot during backoff so a saturated ClickHouse is never offered more
 * concurrent load. Upstream, jobs slow down, the BullMQ queue absorbs the
 * backlog, and queue depth becomes the scale-out signal.
 *
 * Remote mode (unbounded worker scale-out): when TELEMETRY_WRITER_URL is
 * set, an insert transport (TelemetryWriterClient) replaces the direct
 * ClickHouse call and ships each token group to the dedicated
 * telemetry-writer tier over HTTP. ClickHouse then sees
 * (writerReplicas × maxConcurrentInserts) queries — a constant chosen by
 * the operator — no matter how many worker pods exist. Everything else
 * (dedup tokens, ack-after-flush, retries, backpressure) is unchanged; the
 * writer tier runs this same class with the default direct transport.
 *
 * Tracing: a job's rows spend most of their time here waiting - for
 * capacity, for their batch to fill or its maxWaitMs timer, for an insert
 * slot - and none of that was in any trace: it showed as "self time" of the
 * ingest method that awaited the ack (4.26 s of one metrics job's trace).
 * So a traced submission gets a span of its own in the submitter's trace,
 * "TelemetryFanInWriter.submit <table>", from submit() until its ack, with
 * an event when its rows are buffered and one when their batch is cut. A
 * batch carries rows of many jobs, so it is a trace of its own,
 * "TelemetryFanInWriter.insert <table>", holding the ClickHouse INSERTs and
 * their retries; it links to every submission it carries and each of them
 * links back to it.
 */

export interface FanInInsertTarget {
  /*
   * The table, and the key it is partitioned by: a submission whose rows
   * fall in many of its partitions is inserted on its own (submit).
   */
  model: { tableName: string; partitionKey?: string | undefined };
  insertJsonRows(
    rows: Array<JSONObject>,
    options?: {
      dedupToken?: string | undefined;
      clickhouseSettings?: ClickHouseSettings | undefined;
    },
  ): Promise<void>;
  /*
   * Rows already written as JSONEachRow lines, inserted as they are
   * (submitLines, #12220). A target without it is handed them as rows,
   * parsed.
   */
  insertJsonEachRowLines?(
    lines: JsonEachRowLines,
    options?: {
      dedupToken?: string | undefined;
      clickhouseSettings?: ClickHouseSettings | undefined;
    },
  ): Promise<void>;
  /*
   * Rows already written as JSONCompactEachRowWithNames lines, inserted as
   * they are under their names line (submitLines, #12225). A target without
   * it is handed them as rows, parsed.
   */
  insertJsonCompactLines?(
    lines: JsonCompactEachRowLines,
    options?: {
      dedupToken?: string | undefined;
      clickhouseSettings?: ClickHouseSettings | undefined;
    },
  ): Promise<void>;
  /*
   * The rows with their columns named once, under a names line that is the
   * same for every batch of the table: what a worker's transport posts to
   * the telemetry-writer tier (#12225). Returns null when the rows go as
   * JSONEachRow lines. A target without it has its rows posted as
   * JSONEachRow lines.
   */
  encodeJsonCompactLines?(
    rows: ReadonlyArray<JSONObject>,
  ): JsonCompactEachRowLines | null;
}

export interface FanInSubmitResult {
  /**
   * Settles when ClickHouse accepted the rows (or the insert definitively
   * failed). "Accepted" = durably flushed by default; buffered for async
   * flush when TELEMETRY_WAIT_FOR_ASYNC_INSERT=false.
   */
  flushed: Promise<void>;
}

// How submit() and submitLines() take their rows.
export interface FanInSubmitOptions {
  clickhouseSettings?: ClickHouseSettings | undefined;
  /*
   * A token the rows already carry. Without `coalesce: true`, a tokened
   * submission is inserted on its own under it. Telemetry jobs pass none,
   * so their rows merge across jobs (#11545).
   */
  dedupToken?: string | undefined;
  /*
   * Allow this submission to merge with other compatible submissions for
   * the same table even when `dedupToken` is set (#11739, #11726). Used by
   * the telemetry-writer tier so concurrent worker POSTs coalesce into
   * large ClickHouse blocks while preserving the incoming token as a
   * trace/log label.
   */
  coalesce?: boolean | undefined;
  /*
   * Insert the table as soon as an insert slot is free, without waiting
   * for more rows.
   */
  due?: boolean | undefined;
  /*
   * Whether an insert of these rows that ClickHouse keeps refusing may
   * be held (HOLD, DON'T DROP). Unset: when submitted inside a telemetry
   * queue job (FanInHoldContext) without a token or coalescing - the
   * writer tier answering a worker never holds, so the worker does.
   */
  mayBeHeld?: boolean | undefined;
}

/*
 * Pluggable delivery for one token group. The default transport inserts
 * directly into ClickHouse via target.insertJsonRows; the remote transport
 * (TelemetryWriterClient) ships the group to the telemetry-writer tier over
 * HTTP instead, so worker pods add no telemetry INSERT load to ClickHouse
 * and fleet-wide insert concurrency is bounded by the writer tier's size,
 * not by worker replica count. Transports signal "retry me with the same token"
 * by throwing TransientInsertError (or any error isRetryableInsertError
 * recognizes).
 */
export type FanInInsertTransport = (
  target: FanInInsertTarget,
  rows: Array<JSONObject>,
  options: {
    dedupToken: string;
    clickhouseSettings: ClickHouseSettings | undefined;
    /*
     * How many rows each submission of the group holds, in order: the rows
     * are theirs, one after another. A transport that must split the group
     * splits it between submissions, so each job's rows still go out
     * together, stored together or not at all (a Kubernetes cost job's
     * retry skips the windows it finds stored, #11545).
     */
    submissionRowCounts?: Array<number> | undefined;
  },
) => Promise<void>;

export interface FanInWriterOptions {
  /** Target rows per ClickHouse insert. Buffers flush as soon as they reach this. */
  maxBatchRows: number;
  /**
   * Per-table override of maxBatchRows, keyed on the ClickHouse table name.
   *
   * The batcher counts ROWS, not bytes, so one global number cannot be right
   * for tables whose rows differ by three orders of magnitude. A session
   * replay chunk row carries the whole decompressed rrweb payload in a single
   * column (100 KB+ is ordinary), so the 100,000 default would attempt a
   * multi-hundred-MB insert.
   */
  maxBatchRowsByTable?: Record<string, number> | undefined;
  /** Max time rows sit buffered before a flush is forced, ms. */
  maxWaitMs: number;
  /**
   * Insert every table's rows once this many submissions wait in the
   * writer: each is a job's rows, and the job holds its worker slot until
   * they are inserted. A table goes when an insert slot is free for it;
   * with every slot busy (a slow ClickHouse) it keeps gathering rows and
   * goes with the next slot that frees, or at maxWaitMs. Unset: rows wait
   * for maxBatchRows or maxWaitMs only, as before it existed.
   */
  flushAtSubmissions?: number | undefined;
  /** Per-pod cap on concurrent ClickHouse inserts across all tables. */
  maxConcurrentInserts: number;
  /**
   * High-water mark of reserved+buffered+in-flight rows. A whole submission
   * may cross it once; later submit() calls wait for capacity to be released.
   */
  maxPendingRows: number;
  /**
   * Optional byte ceiling per ClickHouse batch (estimated without calling
   * JSON.stringify). Keeps wide log/span/replay payloads from accumulating
   * hundreds of megabytes under a row-count-only threshold.
   */
  maxBatchBytes?: number | undefined;
  /**
   * Optional byte ceiling for reserved+buffered+in-flight rows across all
   * tables. Bounds per-pod heap memory under wide-row workloads.
   */
  maxPendingBytes?: number | undefined;
  retryMaxAttempts: number;
  retryBaseDelayMs: number;
  retryMaxDelayMs: number;
  /**
   * How long an insert ClickHouse keeps refusing for overload, or cannot be
   * reached for, is held and retried after retryMaxAttempts, before the
   * submissions in it fail (HOLD, DON'T DROP). Only submissions that may be
   * held (FanInHoldContext) are; 0 or unset holds nothing.
   */
  holdMaxMs?: number | undefined;
  /** The longest wait between two tries of a held insert. */
  holdRetryMaxDelayMs?: number | undefined;
  /** Injectable for tests: the clock a hold is measured by. */
  now?: () => number;
  /** Injectable for tests: whether the process is shutting down. */
  isShuttingDown?: () => boolean;
  /** Injectable for tests: settles when the process starts shutting down. */
  whenShuttingDown?: () => Promise<void>;
  /**
   * ClickHouse settings under every insert this writer makes into ClickHouse
   * itself (not through a transport): a submission's own settings are laid
   * over them and win. Production sets the async-insert buffer limits that
   * keep a table to about one part a second however many writers insert
   * (readAsyncInsertBufferSettingsFromEnv). Unset: the submission's
   * settings, untouched.
   */
  insertClickhouseSettings?: ClickHouseSettings | undefined;
  /** Injectable for tests. */
  sleep?: (ms: number) => Promise<void>;
}

/*
 * Marker for transient failures raised by a pluggable insert transport
 * (e.g. the remote telemetry-writer client): overload shedding (HTTP 429),
 * writer-tier unavailability (503), or an ambiguous network failure. The
 * writer retries these with the SAME token, which labels the group on the
 * writer tier; ClickHouse never sees it on an async insert (#11536), so an
 * ambiguous failure whose rows actually landed may land them twice.
 */
export class TransientInsertError extends Error {
  public constructor(message: string) {
    super(message);
    this.name = "TransientInsertError";
  }
}

export class FanInInsertError extends Error {
  /*
   * The final underlying failure, kept structured so the telemetry-writer
   * HTTP endpoint can map "gave up on a transient error" to 503 (caller
   * should retry with the same token) vs. a definitive failure to 500.
   */
  public readonly causeError: unknown;

  public constructor(data: {
    tableName: string;
    attempts: number;
    cause: unknown;
  }) {
    const causeMessage: string =
      data.cause instanceof Error ? data.cause.message : String(data.cause);
    super(
      `Fan-in insert into ${data.tableName} failed after ${data.attempts} attempt(s): ${causeMessage}`,
    );
    this.name = "FanInInsertError";
    this.causeError = data.cause;
    if (data.cause instanceof Error && data.cause.stack) {
      this.stack = `${this.stack}\nCaused by: ${data.cause.stack}`;
    }
  }
}

/*
 * A held insert (HOLD, DON'T DROP) the writer stopped holding because its
 * process is shutting down. None of its rows were stored. The jobs that
 * submitted them hand themselves back to their queue (ProcessTelemetry), so
 * a worker that keeps running stores them, without using up an attempt.
 */
export class FanInHoldInterruptedError extends FanInInsertError {
  public constructor(data: {
    tableName: string;
    attempts: number;
    cause: unknown;
  }) {
    super(data);
    this.name = "FanInHoldInterruptedError";
  }
}

/*
 * The first error in `err`'s chain - itself, then what it wraps (`cause`,
 * FanInInsertError's `causeError`, an AggregateError's `errors`) - that
 * `matches`, or null. Bounded, so a cycle in a chain cannot loop.
 */
export function findInErrorChain(
  err: unknown,
  matches: (candidate: unknown) => boolean,
): unknown {
  const pending: Array<unknown> = [err];
  const seen: Set<unknown> = new Set();

  while (pending.length > 0 && seen.size < 32) {
    const candidate: unknown = pending.shift();

    if (candidate === null || candidate === undefined || seen.has(candidate)) {
      continue;
    }

    seen.add(candidate);

    if (matches(candidate)) {
      return candidate;
    }

    if (typeof candidate !== "object") {
      continue;
    }

    const record: {
      cause?: unknown;
      causeError?: unknown;
      errors?: unknown;
    } = candidate as {
      cause?: unknown;
      causeError?: unknown;
      errors?: unknown;
    };

    pending.push(record.cause, record.causeError);

    if (Array.isArray(record.errors)) {
      pending.push(...record.errors);
    }
  }

  return null;
}

// Whether `err` is, or wraps, a held insert interrupted by shutdown.
export function isFanInHoldInterrupted(err: unknown): boolean {
  return (
    findInErrorChain(err, (candidate: unknown): boolean => {
      return (
        candidate instanceof FanInHoldInterruptedError ||
        (candidate as { name?: unknown } | null)?.name ===
          "FanInHoldInterruptedError"
      );
    }) !== null
  );
}

/*
 * Whether `err` is, or wraps, an insert the writer gave up on while
 * ClickHouse was still refusing it for overload or out of reach - storage
 * pushing back, not anything wrong with the rows.
 */
export function isStorageRefusal(err: unknown): boolean {
  return (
    findInErrorChain(err, (candidate: unknown): boolean => {
      const isFanInError: boolean =
        candidate instanceof FanInInsertError ||
        (candidate as { name?: unknown } | null)?.name === "FanInInsertError";

      return (
        isFanInError &&
        isRetryableInsertError(
          (candidate as { causeError?: unknown }).causeError,
        )
      );
    }) !== null
  );
}

type PendingSubmission = {
  /*
   * The rows: as objects (submit), or as the lines a worker wrote them in
   * (submitLines: the telemetry-writer tier's NDJSON). Those are JSONEachRow
   * lines (#12220), or JSONCompactEachRowWithNames lines under their names
   * line (#12225).
   */
  rows: Array<JSONObject> | null;
  lines: InsertLines | null;
  rowCount: number;
  estimatedBytes: number;
  clickhouseSettings: ClickHouseSettings | undefined;
  /*
   * The token the submission named (submit's options.dedupToken). When
   * `coalesce` is false, a tokened submission is inserted on its own under
   * this token (for synchronous/explicitly-deduped callers). When `coalesce`
   * is true (the telemetry-writer tier merging async worker groups, #11739 /
   * #11726), the token is kept as a label for logs/traces while compatible
   * submissions merge into a single ClickHouse INSERT per batch.
   */
  dedupToken: string | undefined;
  coalesce: boolean;
  /*
   * Whether an insert of these rows that ClickHouse keeps refusing may be
   * held (HOLD, DON'T DROP): a telemetry job's untokened rows. A group is
   * held only when every submission in it may be.
   */
  mayBeHeld: boolean;
  resolveAck: () => void;
  rejectAck: (err: Error) => void;
  // The submission's span, when it was submitted inside a trace.
  span: Span | undefined;
};

/*
 * Which submissions' rows can share one insert body. Rows and JSONEachRow
 * lines can: rows are written as lines beside the lines. Compact lines
 * (#12225) share a body only with compact lines under the same names line.
 * Workers on one release name a table's columns the same way, so their
 * posts still merge.
 */
function insertBodyKeyOf(submission: PendingSubmission): string {
  const lines: InsertLines | null = submission.lines;

  return lines && isJsonCompactEachRowLines(lines)
    ? `compact:${lines.names.toString("latin1")}`
    : "";
}

// The names line every submission of a group is compact lines under, or null.
function compactNamesOf(group: Array<PendingSubmission>): Buffer | null {
  let names: Buffer | null = null;

  for (const submission of group) {
    const lines: InsertLines | null = submission.lines;

    if (!lines || !isJsonCompactEachRowLines(lines)) {
      return null;
    }

    if (names === null) {
      names = lines.names;
    } else if (!names.equals(lines.names)) {
      return null;
    }
  }

  return names;
}

// Lines, parsed: for a transport, or a target that inserts only rows.
function decodeLines(lines: InsertLines): Array<JSONObject> {
  return isJsonCompactEachRowLines(lines)
    ? JsonCompactEachRowBody.decode(lines)
    : JsonEachRowBody.decode(lines);
}

/*
 * Canonical key for grouping coalesced submissions that share compatible
 * ClickHouse settings so merging never drops or cross-contaminates settings.
 */
function canonicalizeClickhouseSettings(
  settings: ClickHouseSettings | undefined,
): string {
  if (!settings) {
    return "";
  }

  const record: Record<string, unknown> = settings as Record<string, unknown>;
  const keys: Array<string> = Object.keys(record)
    .filter((key: string): boolean => {
      return record[key] !== undefined;
    })
    .sort();

  if (keys.length === 0) {
    return "";
  }

  const ordered: Record<string, unknown> = {};
  for (const key of keys) {
    writeOwnValue(ordered, key, record[key]);
  }
  return JSON.stringify(ordered);
}

/*
 * Fast approximate JSON byte-size estimator used for byte-bounded batching
 * and backpressure without paying JSON.stringify() CPU or allocations.
 */
const MAX_BYTE_ESTIMATE_DEPTH: number = 3;
const MAX_ARRAY_SAMPLE_ITEMS: number = 32;

function estimateJsonValueBytes(value: unknown, depth: number): number {
  if (value === null || value === undefined) {
    return 4;
  }

  const valueType: string = typeof value;
  if (valueType === "string") {
    return (value as string).length + 2;
  }
  if (valueType === "number") {
    return 12;
  }
  if (valueType === "boolean") {
    return 5;
  }
  if (valueType !== "object") {
    return 8;
  }

  if (Buffer.isBuffer(value) || value instanceof Uint8Array) {
    return value.byteLength;
  }

  if (depth >= MAX_BYTE_ESTIMATE_DEPTH) {
    return 64;
  }

  if (Array.isArray(value)) {
    const len: number = value.length;
    if (len === 0) {
      return 2;
    }
    const sampleCount: number =
      len > MAX_ARRAY_SAMPLE_ITEMS ? MAX_ARRAY_SAMPLE_ITEMS : len;
    let sum: number = 0;
    for (let i: number = 0; i < sampleCount; i++) {
      sum += estimateJsonValueBytes(value[i], depth + 1) + 1;
    }
    return sampleCount < len
      ? Math.ceil((sum * len) / sampleCount) + 2
      : sum + 2;
  }

  let total: number = 2;
  const record: Record<string, unknown> = value as Record<string, unknown>;
  for (const key in record) {
    if (Object.prototype.hasOwnProperty.call(record, key)) {
      total += key.length + 4 + estimateJsonValueBytes(record[key], depth + 1);
    }
  }
  return total;
}

export function estimateRowsBytes(rows: Array<JSONObject>): number {
  let total: number = 0;
  for (let i: number = 0; i < rows.length; i++) {
    total += estimateJsonValueBytes(rows[i], 0) + 1;
  }
  return total;
}

/*
 * A batch links to at most this many of its submissions - the SDK keeps 128
 * links a span - and counts them all in oneuptime.fanin.submissions.
 */
const MAX_BATCH_SPAN_LINKS: number = 100;

type TableBuffer = {
  target: FanInInsertTarget;
  submissions: Array<PendingSubmission>;
  rowCount: number;
  byteCount: number;
  timer: NodeJS.Timeout | null;
  /*
   * Due - flushAtSubmissions submissions waited - but every insert slot was
   * busy: it goes with the next slot that frees, or at maxWaitMs.
   */
  waitsForSlot: boolean;
};

type CapacityWaiter = {
  rowCount: number;
  byteCount: number;
  resolve: () => void;
};

/*
 * ClickHouse server error codes that indicate transient overload or an
 * ambiguous outcome, retried in place. An overload refusal stored nothing,
 * so its retry stores the rows once; after an ambiguous outcome whose rows
 * had landed (209, 210, 319) the retry stores them again - no token reaches
 * ClickHouse on an async insert to drop it (#11536) - which every signal
 * accepts rather than losing the rows.
 *   202 TOO_MANY_SIMULTANEOUS_QUERIES, 209 SOCKET_TIMEOUT,
 *   210 NETWORK_ERROR, 241 MEMORY_LIMIT_EXCEEDED, 252 TOO_MANY_PARTS,
 *   319 UNKNOWN_STATUS_OF_INSERT
 * But not 252 for an insert's rows falling in too many partitions
 * (isTooManyPartitionsError): that is about the rows, not the storage.
 * NOTE: the client exposes `code` as a STRING (e.g. "202").
 */
const RETRYABLE_CLICKHOUSE_CODES: Set<string> = new Set([
  "202",
  "209",
  "210",
  "241",
  "252",
  "319",
]);

const NUMERIC_ERROR_CODE_REGEX: RegExp = /^\d+$/;

const RETRYABLE_SOCKET_CODES: Set<string> = new Set([
  "ECONNRESET",
  "ECONNREFUSED",
  "ECONNABORTED",
  "ETIMEDOUT",
  "EPIPE",
  "EAI_AGAIN",
]);

/*
 * TOO MANY PARTITIONS FOR ONE INSERT (#12221). ClickHouse writes an insert's
 * rows as a part for each partition they fall in - for telemetry, each day
 * (or month) of their event time - and refuses an insert whose rows fall in
 * more than max_partitions_per_insert_block (100) with TOO_MANY_PARTS, the
 * code it also gives a table with too many active parts. An async insert is
 * checked as the flush it is merged into, with other clients' inserts. So
 * rows a collector back-fills over months fail that whole flush, and every
 * insert in it, however few days the others' rows fall on; retried in place,
 * they fail the next flush the same way. That is not storage pushing back:
 * the insert is never retried in place or held for it. It is made again at
 * once, synchronously - merged with no other insert - with up to
 * TOO_MANY_PARTITIONS_RETRY_MAX_PARTITIONS partitions (insertGroupWithRetry).
 * Its rows are then stored a part per day they fall on, as the flush would
 * have stored them; rows over more days than even that fail, alone, at once.
 *
 * Since #12509 every insert the writer makes allows that many partitions
 * itself (readAsyncInsertBufferSettingsFromEnv), so a flush is refused only
 * when its rows fall on more than 1,000 days, and what is above is for that
 * flush, or for a writer made without those settings. And since #12716 a
 * submission whose rows fall on more than 100 days is never merged into a
 * flush at all: it is inserted on its own, as above, in slices of at most
 * 1,000 days (submitOnTheirOwn).
 */
const TOO_MANY_PARTITIONS_MESSAGE: RegExp =
  /too many partitions for single insert block/i;

/*
 * The partitions one insert retried after such a refusal may write: about
 * 2.7 years of days. Each is a part, and a Keeper commit on a replicated
 * table, as each day of an async flush is.
 */
export const TOO_MANY_PARTITIONS_RETRY_MAX_PARTITIONS: number = 1000;

/*
 * How that insert is made: synchronously - an async one would be merged into
 * a flush again, with other clients' inserts - under the group's token,
 * which a synchronous insert carries (getInsertJsonRowsSettings).
 */
const PARTITIONS_LIFTED_SETTINGS: ClickHouseSettings = {
  async_insert: 0,
  max_partitions_per_insert_block: String(
    TOO_MANY_PARTITIONS_RETRY_MAX_PARTITIONS,
  ),
};

// Whether ClickHouse refused an insert for its rows' falling in too many partitions.
export function isTooManyPartitionsError(err: unknown): boolean {
  if (!(err instanceof Error)) {
    return false;
  }

  const code: unknown = (err as unknown as JSONObject)["code"];

  return (
    String(code) === "252" && TOO_MANY_PARTITIONS_MESSAGE.test(err.message)
  );
}

export function isRetryableInsertError(err: unknown): boolean {
  // Rows over too many days: retried otherwise (insertGroupWithRetry).
  if (isTooManyPartitionsError(err)) {
    return false;
  }

  if (err instanceof ClickHouseError) {
    return RETRYABLE_CLICKHOUSE_CODES.has(err.code);
  }

  if (err instanceof TransientInsertError) {
    return true;
  }

  if (err instanceof Error) {
    // Duck-typed TransientInsertError (duplicated module instances).
    if (err.name === "TransientInsertError") {
      return true;
    }
    const code: unknown = (err as unknown as JSONObject)["code"];
    if (typeof code === "string") {
      if (RETRYABLE_SOCKET_CODES.has(code)) {
        return true;
      }
      // Duck-typed ClickHouseError (in case of duplicated package instances).
      if (NUMERIC_ERROR_CODE_REGEX.test(code)) {
        return RETRYABLE_CLICKHOUSE_CODES.has(code);
      }
    }
    /*
     * @clickhouse/client surfaces its socket-idle request_timeout as a plain
     * Error("Timeout error."), with no code. The outcome is ambiguous (the
     * body may have been received), which is exactly what the per-batch dedup
     * token exists for — retry.
     */
    if (
      err.message.includes("Timeout error") ||
      err.message.includes("socket hang up")
    ) {
      return true;
    }
  }

  return false;
}

/*
 * ClickHouse error codes for rows it cannot read: a line that is not JSON it
 * can parse, or a value that is not its column's type. It refuses the whole
 * insert for one such row - an async insert's rows are stored all together
 * or not at all, each insert on its own even within one flush - so these are
 * about the rows an insert carried, not about ClickHouse:
 *   6 CANNOT_PARSE_TEXT, 16 NO_SUCH_COLUMN_IN_TABLE,
 *   25 CANNOT_PARSE_ESCAPE_SEQUENCE, 26 CANNOT_PARSE_QUOTED_STRING,
 *   27 CANNOT_PARSE_INPUT_ASSERTION_FAILED, 32 ATTEMPT_TO_READ_AFTER_EOF,
 *   33 CANNOT_READ_ALL_DATA, 38 CANNOT_PARSE_DATE, 41 CANNOT_PARSE_DATETIME,
 *   53 TYPE_MISMATCH, 69 ARGUMENT_OUT_OF_BOUND, 70 CANNOT_CONVERT_TYPE,
 *   72 CANNOT_PARSE_NUMBER, 117 INCORRECT_DATA, 128 TOO_LARGE_ARRAY_SIZE,
 *   130 CANNOT_READ_ARRAY_FROM_TEXT, 131 TOO_LARGE_STRING_SIZE,
 *   190 SIZES_OF_ARRAYS_DONT_MATCH, 321 VALUE_IS_OUT_OF_RANGE_OF_DATA_TYPE,
 *   349 CANNOT_INSERT_NULL_IN_ORDINARY_COLUMN, 376 CANNOT_PARSE_UUID,
 *   407 DECIMAL_OVERFLOW, 441 CANNOT_PARSE_DOMAIN_VALUE_FROM_STRING,
 *   467 CANNOT_PARSE_BOOL, 469 VIOLATED_CONSTRAINT,
 *   563 CANNOT_READ_MAP_FROM_TEXT, 632 UNEXPECTED_DATA_AFTER_PARSED_VALUE,
 *   675 CANNOT_PARSE_IPV4, 676 CANNOT_PARSE_IPV6,
 *   691 UNKNOWN_ELEMENT_OF_ENUM
 */
const ROW_DATA_CLICKHOUSE_CODES: Set<string> = new Set([
  "6",
  "16",
  "25",
  "26",
  "27",
  "32",
  "33",
  "38",
  "41",
  "53",
  "69",
  "70",
  "72",
  "117",
  "128",
  "130",
  "131",
  "190",
  "321",
  "349",
  "376",
  "407",
  "441",
  "467",
  "469",
  "563",
  "632",
  "675",
  "676",
  "691",
]);

/*
 * Whether ClickHouse refused an insert for a row it carried (above), rather
 * than for anything about ClickHouse. Duck-typed, as isRetryableInsertError
 * is, for a duplicated @clickhouse/client.
 */
export function isRowDataError(err: unknown): boolean {
  if (!(err instanceof Error)) {
    return false;
  }

  const code: unknown = (err as unknown as JSONObject)["code"];

  return typeof code === "string" && ROW_DATA_CLICKHOUSE_CODES.has(code);
}

type EnvIntReader = (envKey: string, defaultValue: number) => number;

const readPositiveInt: EnvIntReader = (
  envKey: string,
  defaultValue: number,
): number => {
  const raw: string | undefined = process.env[envKey];
  if (!raw) {
    return defaultValue;
  }
  const parsed: number = parseInt(raw, 10);
  return !isNaN(parsed) && parsed > 0 ? parsed : defaultValue;
};

// As readPositiveInt, but 0 is a value (it turns a feature off).
const readNonNegativeInt: EnvIntReader = (
  envKey: string,
  defaultValue: number,
): number => {
  const raw: string | undefined = process.env[envKey];
  if (!raw) {
    return defaultValue;
  }
  const parsed: number = parseInt(raw, 10);
  return !isNaN(parsed) && parsed >= 0 ? parsed : defaultValue;
};

/*
 * HOLD, DON'T DROP (2026-11-27).
 *
 * A telemetry batch is answered 2xx once it is queued, so OneUptime owes it
 * storage. On 2026-11-27 ClickHouse refused metric inserts (TOO_MANY_PARTS,
 * MEMORY_LIMIT_EXCEEDED) for over an hour. This writer retried each insert
 * six times in about half a minute and then failed it; each job it failed
 * was tried twice more, seconds apart, and then dropped for good. Every
 * batch that reached ClickHouse in that hour was lost - customers'
 * heartbeats and host metrics among them - and the monitors watching them
 * paged.
 *
 * So an insert ClickHouse refuses for overload, or cannot be reached for, is
 * now held once its quick retries are spent: tried again with exponential
 * backoff (full jitter, at most holdRetryMaxDelayMs between tries) for up
 * to holdMaxMs, and the submissions in it wait until ClickHouse takes it.
 * Only rows a telemetry queue job submitted are held (FanInHoldContext);
 * every other caller, and the writer tier answering a worker, keeps the
 * quick retries.
 *
 * Holding is how the fleet stops, rather than more retries:
 *   - The rows stay in memory, counted against maxPendingRows and
 *     maxPendingBytes, so a pod's memory stays bounded: once the writer is
 *     full, submit() waits, the jobs wait, a worker whose every slot holds a
 *     job takes no more, and the backlog waits in the queue - where the
 *     edge refuses new batches with a 429 once Valkey fills
 *     (TelemetryIngestShedding), so exporters retry instead of OneUptime
 *     dropping what it acknowledged.
 *   - A held insert lets go of its insert slot while it waits, so inserts
 *     into tables ClickHouse still takes go on; and once one insert into a
 *     table is held, the next ones into it go straight to the held pace
 *     instead of spending quick retries on a ClickHouse that is refusing.
 *     A pod still never sends more than maxConcurrentInserts at once.
 *   - Nothing is decoded twice: the rows wait as they are.
 *
 * A held insert stops being held when its process starts shutting down: its
 * submissions fail with FanInHoldInterruptedError and their jobs go back to
 * their queue for a worker that keeps running (ProcessTelemetry). One still
 * refused after holdMaxMs fails as before, and its job's own retries begin.
 */
export const DEFAULT_FANIN_HOLD_MAX_MS: number = 60 * 60 * 1000;
export const DEFAULT_FANIN_HOLD_RETRY_MAX_DELAY_MS: number = 60 * 1000;

/*
 * ONE PART PER FLUSH, NOT ONE PER INSERT (2026-11-27).
 *
 * Every insert this writer makes says async_insert=1, so ClickHouse is meant
 * to gather the inserts of every writer into one buffer per table and write
 * one part each time the buffer flushes. But an insert that carries more
 * than async_insert_max_data_size of data (10 MiB by default) is not
 * buffered at all: ClickHouse runs it as an ordinary insert, which writes a
 * part of its own. This writer's batches are tens of megabytes, so every one
 * of them was a part, and the parts written a second grew with the number of
 * writers. When one project's metrics flood had KEDA scale the workers from
 * 10 to 139, today's partition of MetricItemV3Local passed
 * parts_to_throw_insert (3,000 parts), inserts failed with TOO_MANY_PARTS,
 * and every retry added to the load.
 *
 * So every insert raises the limit to 100 MiB, which keeps the batches in
 * the buffer, and lets the buffer gather for up to a second - ClickHouse
 * Cloud's defaults for both. A table then gets about one part a second on
 * each ClickHouse server however many workers insert, or one per 100 MiB at
 * a higher rate. A batch larger still is written on its own, a part of more
 * than 100 MiB: the fat part ClickHouse wants anyway.
 *
 * The values must be the same on every insert: ClickHouse buffers together
 * only inserts whose settings are equal (a deduplication token aside), so a
 * value that changed from one insert to the next would give each its own
 * buffer again. `async_insert_busy_timeout_ms` is the name every release
 * knows; from 24.2 it is an alias of async_insert_busy_timeout_max_ms, under
 * the adaptive timeout that reaches it once inserts arrive often.
 */
export const DEFAULT_ASYNC_INSERT_MAX_DATA_SIZE_BYTES: number =
  100 * 1024 * 1024;
export const DEFAULT_ASYNC_INSERT_BUSY_TIMEOUT_MS: number = 1000;

/*
 * Optional writer-tier durability override for ClickHouse async inserts
 * (#11739): once the telemetry-writer tier coalesces worker POSTs into large
 * blocks, setting TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT=true lets writer
 * pods wait for ClickHouse's durable flush (`wait_for_async_insert=1`) before
 * acking workers without altering unrelated direct inserts. Returns undefined
 * when unset so TELEMETRY_WAIT_FOR_ASYNC_INSERT remains the default policy.
 */
export function readWriterWaitForAsyncInsertFromEnv(): boolean | undefined {
  const raw: string = (
    process.env["TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT"] || ""
  )
    .trim()
    .toLowerCase();

  if (raw === "true" || raw === "1") {
    return true;
  }

  if (raw === "false" || raw === "0") {
    return false;
  }

  return undefined;
}

/*
 * BACK-FILLED ROWS STORED IN THE FLUSH THEY ARE MERGED INTO (#12509).
 *
 * An async insert's settings are its flush's: ClickHouse merges into one
 * flush only the inserts whose settings are equal, and writes the flush
 * with them. So every insert raises max_partitions_per_insert_block from
 * 100 to TOO_MANY_PARTITIONS_RETRY_MAX_PARTITIONS (1,000 days, about 2.7
 * years), the limit an insert made again after a refusal has had since
 * #12221, and rows a collector back-fills over months are stored in the
 * flush they share with other clients' rows, a part per day as the insert
 * made again stored them. Before, ClickHouse refused that whole flush:
 *
 *   - waiting for flushes (TELEMETRY_WAIT_FOR_ASYNC_INSERT, the default),
 *     every insert in it failed and was made again on its own: a part each
 *     for every client's rows, where the flush writes one;
 *   - not waiting, nobody heard of it, and every client's rows in it were
 *     lost;
 *   - on a cluster of shards, where the rows go through the Distributed
 *     table, a shard's slice is sent to it later, in the background, with
 *     these settings. A slice over more than 100 days was refused there,
 *     out of the writer's sight. Waiting for flushes, the send failed and
 *     was tried again for good, and every slice queued after it for that
 *     shard waited behind it. Not waiting, the shard took the slice into
 *     its own buffer and lost it, the other clients' rows in it with it.
 *     A slice now carries the same 1,000 days.
 *
 * A flush whose rows fall on more than 1,000 days is still refused, and
 * made again by each writer on its own (TOO MANY PARTITIONS FOR ONE INSERT,
 * above).
 */
export const TELEMETRY_INSERT_MAX_PARTITIONS_SETTINGS: ClickHouseSettings = {
  // A UInt64 setting, which the client types as a string.
  max_partitions_per_insert_block: String(
    TOO_MANY_PARTITIONS_RETRY_MAX_PARTITIONS,
  ),
};

export function readAsyncInsertBufferSettingsFromEnv(): ClickHouseSettings {
  const waitForAsyncInsert: boolean | undefined =
    readWriterWaitForAsyncInsertFromEnv();

  return {
    // A UInt64 setting, which the client types as a string.
    async_insert_max_data_size: String(
      readPositiveInt(
        "TELEMETRY_ASYNC_INSERT_MAX_DATA_SIZE_BYTES",
        DEFAULT_ASYNC_INSERT_MAX_DATA_SIZE_BYTES,
      ),
    ),
    async_insert_busy_timeout_ms: readPositiveInt(
      "TELEMETRY_ASYNC_INSERT_BUSY_TIMEOUT_MS",
      DEFAULT_ASYNC_INSERT_BUSY_TIMEOUT_MS,
    ),
    ...TELEMETRY_INSERT_MAX_PARTITIONS_SETTINGS,
    ...(waitForAsyncInsert !== undefined
      ? { wait_for_async_insert: waitForAsyncInsert ? 1 : 0 }
      : {}),
  };
}

export function readFanInWriterOptionsFromEnv(): FanInWriterOptions {
  return {
    insertClickhouseSettings: readAsyncInsertBufferSettingsFromEnv(),
    maxBatchRows: readPositiveInt("TELEMETRY_FANIN_MAX_BATCH_ROWS", 100_000),
    /*
     * Session replay is the one signal whose row size makes the global row
     * count dangerous. At the ingest gate's own permitted rate a 5s maxWaitMs
     * window buffers well over a thousand 100 KB+ rows, so the default here
     * is deliberately two orders of magnitude below the global one.
     */
    maxBatchRowsByTable: {
      RumSessionChunkV1: readPositiveInt(
        "TELEMETRY_FANIN_MAX_BATCH_ROWS_SESSION_REPLAY",
        2000,
      ),
    },
    maxWaitMs: readPositiveInt("TELEMETRY_FANIN_MAX_WAIT_MS", 5000),
    /*
     * A job holds its worker slot until ClickHouse has its rows, so a job
     * waits as long as its rows do. With rows waiting out maxWaitMs, one
     * App's TELEMETRY_CONCURRENCY (100) jobs could finish no more than
     * about 100 / 4.5 s = 22 OTLP batches a second while its CPU sat half
     * idle (#6086). So the rows go once four fifths that many submissions
     * wait on them - a job hands over one or more (its logs, the exceptions
     * in them), so that is at most four fifths of the worker's jobs, and a
     * busy worker never waits out the window - while a quieter one still
     * sends few, full inserts. Each of those was a part of its own while it
     * carried more than ClickHouse's default 10 MiB async-insert limit - its
     * deduplication token never kept it apart, ClickHouse leaves the token
     * out of what it buffers inserts by - and ClickHouse merges every part
     * again (insertClickhouseSettings above now keeps them buffered
     * together). Under the perf kit's steady load (15
     * batches a second) this inserts a quarter more often than the 5 s
     * window did (at half the concurrency: twice as often), where a fixed
     * 200 ms wait made nine times the parts and four times ClickHouse's CPU.
     */
    flushAtSubmissions: Math.max(
      1,
      Math.floor((readPositiveInt("TELEMETRY_CONCURRENCY", 100) * 4) / 5),
    ),
    maxConcurrentInserts: readPositiveInt(
      "TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS",
      4,
    ),
    /*
     * Must stay comfortably above maxBatchRows: if the two are equal, the
     * instant a full batch is cut every submitter blocks until that whole
     * batch finishes inserting — no pipelining. 2x allows one batch in
     * flight while the next fills.
     */
    maxPendingRows: readPositiveInt(
      "TELEMETRY_FANIN_MAX_PENDING_ROWS",
      200_000,
    ),
    /*
     * Byte-bounded ceilings paired with the row caps above: wide log/span
     * rows can reach tens of kilobytes each, so capping batch size at 32 MiB
     * (aligned with TelemetryWriterClient's 30 MB wire cap) and total pending
     * bytes at 128 MiB prevents worker/writer OOMs under fat payloads.
     */
    maxBatchBytes: readPositiveInt(
      "TELEMETRY_FANIN_MAX_BATCH_BYTES",
      32 * 1024 * 1024,
    ),
    maxPendingBytes: readPositiveInt(
      "TELEMETRY_FANIN_MAX_PENDING_BYTES",
      128 * 1024 * 1024,
    ),
    retryMaxAttempts: readPositiveInt("TELEMETRY_FANIN_RETRY_MAX_ATTEMPTS", 6),
    retryBaseDelayMs: readPositiveInt(
      "TELEMETRY_FANIN_RETRY_BASE_DELAY_MS",
      250,
    ),
    retryMaxDelayMs: readPositiveInt(
      "TELEMETRY_FANIN_RETRY_MAX_DELAY_MS",
      10_000,
    ),
    holdMaxMs: readNonNegativeInt(
      "TELEMETRY_FANIN_HOLD_MAX_MS",
      DEFAULT_FANIN_HOLD_MAX_MS,
    ),
    holdRetryMaxDelayMs: readPositiveInt(
      "TELEMETRY_FANIN_HOLD_RETRY_MAX_DELAY_MS",
      DEFAULT_FANIN_HOLD_RETRY_MAX_DELAY_MS,
    ),
  };
}

export class TelemetryFanInWriter {
  private options: FanInWriterOptions;
  private buffers: Map<string, TableBuffer> = new Map();
  private pendingRows: number = 0;
  private pendingBytes: number = 0;
  private capacityWaiters: Set<CapacityWaiter> = new Set();
  private activeInserts: number = 0;
  private insertSlotWaiters: Array<() => void> = [];
  // Submissions in the buffers, not yet cut into a batch.
  private bufferedSubmissions: number = 0;
  // Tables due but waiting for a free insert slot, first due first.
  private tablesWaitingForSlot: Set<string> = new Set();
  private inFlightDispatches: Set<Promise<void>> = new Set();
  /*
   * Submits that have been called but have not yet buffered their rows
   * (parked at the waitForCapacity await, or merely yielding its one
   * microtask). flushAll() must not conclude the drain while any exist —
   * their rows would land just after the final cut and strand.
   */
  private acceptingSubmits: number = 0;
  private shutdownHandlerRegistered: boolean = false;
  private insertTransport: FanInInsertTransport | null = null;
  // How many inserts into each table are being held (HOLD, DON'T DROP).
  private heldInsertsByTable: Map<string, number> = new Map();

  public constructor(options: FanInWriterOptions) {
    this.options = options;
  }

  /*
   * Install (or clear, with null) a custom delivery transport for token
   * groups. Set once at boot when TELEMETRY_WRITER_URL is configured;
   * batching, dedup-token capture, the per-pod semaphore, retry/backoff,
   * and backpressure all stay in front of it unchanged.
   */
  public setInsertTransport(transport: FanInInsertTransport | null): void {
    this.insertTransport = transport;
  }

  public hasInsertTransport(): boolean {
    return this.insertTransport !== null;
  }

  /** Test hook: override options on the shared instance (e.g. shrink maxWaitMs). */
  public configure(partial: Partial<FanInWriterOptions>): void {
    this.options = { ...this.options, ...partial };
  }

  public getPendingBytes(): number {
    return this.pendingBytes;
  }

  private hasByteLimits(): boolean {
    const maxBatchBytes: number | undefined = this.options.maxBatchBytes;
    const maxPendingBytes: number | undefined = this.options.maxPendingBytes;
    return (
      (typeof maxBatchBytes === "number" && maxBatchBytes > 0) ||
      (typeof maxPendingBytes === "number" && maxPendingBytes > 0)
    );
  }

  public getStats(): {
    bufferedRows: number;
    pendingRows: number;
    activeInserts: number;
  } {
    let bufferedRows: number = 0;
    for (const buffer of this.buffers.values()) {
      bufferedRows += buffer.rowCount;
    }
    return {
      bufferedRows,
      pendingRows: this.pendingRows,
      activeInserts: this.activeInserts,
    };
  }

  /*
   * Hand a batch of rows to the writer. Takes ownership of the `rows` array —
   * callers must not mutate it afterwards.
   *
   * Awaiting submit() itself is the backpressure point: it resolves once the
   * rows are accepted into the buffer (immediately under normal load, later
   * when the pod is at maxPendingRows). The returned `flushed` promise is the
   * acceptance ack — resolve it into the job's pending-ack list and await
   * before completing the job.
   *
   * All submitters of one table must pass identical clickhouseSettings: a
   * batch mixes submissions and applies the first submission's settings.
   */
  public async submit(
    target: FanInInsertTarget,
    rows: Array<JSONObject>,
    options?: FanInSubmitOptions,
  ): Promise<FanInSubmitResult> {
    if (!rows || rows.length === 0) {
      return { flushed: Promise.resolve() };
    }

    const tableName: string = target.model.tableName;

    const slices: Array<Array<JSONObject>> | null = sliceRowsByPartition({
      rows: rows,
      partition: this.getRowsPartitionOf(target),
      mergeableMaxPartitions: MERGEABLE_MAX_PARTITIONS,
      sliceMaxPartitions: TOO_MANY_PARTITIONS_RETRY_MAX_PARTITIONS,
    });

    if (slices) {
      return this.submitOnTheirOwn(target, slices, options);
    }

    /*
     * Which projects' first telemetry of this kind the rows may be (issue
     * #6830): read now, while the rows are the submitter's as handed over,
     * and kept only once ClickHouse accepts them (enqueue). Null - and free -
     * for a table that is no telemetry kind, or projects known to have it.
     */
    const pendingMilestones: PendingTelemetryMilestones | null =
      TelemetryMilestones.collect(tableName, rows);
    // And, of spans, which projects' first AI call they may be (#7325).
    const pendingLlmCalls: PendingTelemetryMilestones | null =
      TelemetryMilestones.collectLlmCalls(tableName, rows);

    return this.enqueue(
      target,
      {
        rows: rows,
        lines: null,
        rowCount: rows.length,
        estimatedBytes: this.hasByteLimits() ? estimateRowsBytes(rows) : 0,
      },
      options,
      [pendingMilestones, pendingLlmCalls],
    );
  }

  /*
   * ROWS OVER MANY DAYS, ON THEIR OWN (#12716).
   *
   * A submission's rows go into one insert with other submissions' rows of
   * the same table, which ClickHouse merges further into an async flush.
   * Rows a collector back-fills can fall in hundreds of partitions - days
   * of event time - and on a cluster each shard is sent its slice of an
   * insert, checked there against the partitions one insert may write
   * (TOO_MANY_PARTITIONS_RETRY_MAX_PARTITIONS, #12509). A job's rows over
   * more days than that were refused: by the inserting server, for a table
   * sharded with their time, so the job failed and its rows were lost; or,
   * all sent to another shard, by that shard, in the background and out of
   * the writer's sight - sent again for good, every slice queued after it
   * for that shard waiting behind it.
   *
   * So rows that fall in more partitions than ClickHouse lets one insert
   * write by default (MERGEABLE_MAX_PARTITIONS) are merged with no one
   * else's: they are inserted on their own, synchronously, allowed up to
   * TOO_MANY_PARTITIONS_RETRY_MAX_PARTITIONS, as #12221's retry makes an
   * insert ClickHouse refused. Rows over more partitions even than that are
   * sliced, a partition's rows in one slice, and each slice is inserted so;
   * they are stored where they failed before. No insert, and no shard's
   * slice of one, then holds more partitions than ClickHouse takes, and a
   * flush holds only submissions of a hundred days or fewer.
   *
   * Each slice is inserted under its own token, which its retries keep, and
   * may be held as the submission's rows could be. The submission's ack
   * waits for every slice; a slice that fails fails it, and the slices
   * stored before stay stored.
   */
  private async submitOnTheirOwn(
    target: FanInInsertTarget,
    slices: Array<Array<JSONObject>>,
    options: FanInSubmitOptions | undefined,
  ): Promise<FanInSubmitResult> {
    const tableName: string = target.model.tableName;
    const token: string =
      options?.dedupToken || `fanin:${tableName}:${UUID.generateTimeOrdered()}`;
    const mayBeHeld: boolean =
      options?.mayBeHeld ??
      (!options?.dedupToken && !options?.coalesce && mayRowsBeHeld());
    const acks: Array<Promise<void>> = [];

    for (let index: number = 0; index < slices.length; index++) {
      const rows: Array<JSONObject> = slices[index]!;

      const submitted: FanInSubmitResult = await this.enqueue(
        target,
        {
          rows: rows,
          lines: null,
          rowCount: rows.length,
          estimatedBytes: this.hasByteLimits() ? estimateRowsBytes(rows) : 0,
        },
        {
          ...options,
          clickhouseSettings: {
            ...(options?.clickhouseSettings || {}),
            ...PARTITIONS_LIFTED_SETTINGS,
          },
          dedupToken:
            slices.length === 1
              ? token
              : `${token}:${index + 1}/${slices.length}`,
          coalesce: false,
          mayBeHeld: mayBeHeld,
        },
        [
          TelemetryMilestones.collect(tableName, rows),
          TelemetryMilestones.collectLlmCalls(tableName, rows),
        ],
      );

      acks.push(submitted.flushed);
    }

    return {
      flushed: Promise.all(acks).then((): void => {
        return undefined;
      }),
    };
  }

  // How a table's rows fall in partitions, read once from its partition key.
  private readonly rowsPartitions: Map<string, RowsPartition | null> =
    new Map();

  private getRowsPartitionOf(target: FanInInsertTarget): RowsPartition | null {
    const partitionKey: string | undefined = target.model.partitionKey;

    if (!partitionKey) {
      return null;
    }

    let partition: RowsPartition | null | undefined =
      this.rowsPartitions.get(partitionKey);

    if (partition === undefined) {
      partition = getRowsPartition(partitionKey);
      this.rowsPartitions.set(partitionKey, partition);
    }

    return partition;
  }

  /*
   * Hand over rows already written as lines - a worker's, posted to the
   * telemetry-writer tier as NDJSON - to be inserted as they are: no row
   * parsed, measured or written again, their bytes counted as they are. The
   * lines are JSONEachRow's (#12220) or JSONCompactEachRowWithNames' under
   * their names line (#12225). Compact lines merge only with compact lines
   * under the same names line. As submit() otherwise. Their projects'
   * milestones are the worker's to mark (TelemetryMilestones), once this ack
   * reaches it.
   */
  public async submitLines(
    target: FanInInsertTarget,
    lines: InsertLines,
    options?: FanInSubmitOptions,
  ): Promise<FanInSubmitResult> {
    if (!lines || lines.rowCount === 0) {
      return { flushed: Promise.resolve() };
    }

    return this.enqueue(
      target,
      {
        rows: null,
        lines: lines,
        rowCount: lines.rowCount,
        estimatedBytes: this.hasByteLimits()
          ? lines.byteLength + (lines.names?.byteLength ?? 0)
          : 0,
      },
      options,
      [],
    );
  }

  private async enqueue(
    target: FanInInsertTarget,
    payload: {
      rows: Array<JSONObject> | null;
      lines: InsertLines | null;
      rowCount: number;
      estimatedBytes: number;
    },
    options: FanInSubmitOptions | undefined,
    milestones: Array<PendingTelemetryMilestones | null>,
  ): Promise<FanInSubmitResult> {
    this.registerShutdownHandlerOnce();
    if (this === defaultWriter) {
      AppMetrics.registerFanInGauges(() => {
        const perTable: Array<{ table: string; bufferedRows: number }> = [];
        for (const [name, buf] of this.buffers) {
          perTable.push({ table: name, bufferedRows: buf.rowCount });
        }
        return {
          pendingRows: this.pendingRows,
          pendingBytes: this.pendingBytes,
          activeInserts: this.activeInserts,
          capacityWaiters: this.capacityWaiters.size,
          perTable: perTable,
        };
      });
    }

    const tableName: string = target.model.tableName;

    const dedupToken: string | undefined = options?.dedupToken;
    const coalesce: boolean = Boolean(options?.coalesce);
    const mayBeHeld: boolean =
      options?.mayBeHeld ?? (!dedupToken && !coalesce && mayRowsBeHeld());

    const rowCount: number = payload.rowCount;
    const estimatedBytes: number = payload.estimatedBytes;

    // The milestones to mark once ClickHouse accepts the rows (submit).
    const pendingMilestones: Array<PendingTelemetryMilestones> =
      milestones.filter(
        (
          pending: PendingTelemetryMilestones | null,
        ): pending is PendingTelemetryMilestones => {
          return pending !== null;
        },
      );

    // Started before the capacity wait, so the span shows that wait too.
    const span: Span | undefined = startSubmissionSpan(
      tableName,
      rowCount,
      dedupToken,
      estimatedBytes,
    );

    this.acceptingSubmits++;
    try {
      await this.waitForCapacity(rowCount, estimatedBytes);

      span?.addEvent("fanin.buffered");

      let buffer: TableBuffer | undefined = this.buffers.get(tableName);
      if (!buffer) {
        buffer = {
          target,
          submissions: [],
          rowCount: 0,
          byteCount: 0,
          timer: null,
          waitsForSlot: false,
        };
        this.buffers.set(tableName, buffer);
      }

      let resolveAck: () => void = () => {};
      let rejectAck: (err: Error) => void = () => {};
      const flushed: Promise<void> = new Promise<void>(
        (resolve: () => void, reject: (err: Error) => void) => {
          resolveAck = (): void => {
            endSubmissionSpan(span);
            resolve();
          };
          rejectAck = (err: Error): void => {
            endSubmissionSpan(span, err);
            reject(err);
          };
        },
      );

      if (pendingMilestones.length > 0) {
        flushed.then(
          (): void => {
            for (const pending of pendingMilestones) {
              TelemetryMilestones.markReached(pending);
            }
          },
          (): void => {
            /*
             * Refused or failed: no milestone. The submitter hears of the
             * failure through its own ack.
             */
          },
        );
      }

      buffer.submissions.push({
        rows: payload.rows,
        lines: payload.lines,
        rowCount,
        estimatedBytes,
        clickhouseSettings: options?.clickhouseSettings,
        dedupToken,
        coalesce,
        mayBeHeld,
        resolveAck,
        rejectAck,
        span,
      });
      buffer.rowCount += rowCount;
      buffer.byteCount += estimatedBytes;
      this.bufferedSubmissions++;

      const maxBatchBytes: number | undefined = this.options.maxBatchBytes;
      const reachedByteCap: boolean =
        typeof maxBatchBytes === "number" &&
        maxBatchBytes > 0 &&
        buffer.byteCount >= maxBatchBytes;

      if (
        buffer.rowCount >= this.getMaxBatchRows(tableName) ||
        reachedByteCap
      ) {
        this.cutAndDispatch(tableName, false);
      }

      if (this.isFlushDue()) {
        this.flushDueTables();
      } else if (options?.due) {
        this.flushDueTable(tableName, buffer);
      }

      if (buffer.rowCount > 0 && !buffer.timer) {
        buffer.timer = setTimeout(() => {
          const timedBuffer: TableBuffer | undefined =
            this.buffers.get(tableName);
          if (timedBuffer) {
            timedBuffer.timer = null;
          }
          this.cutAndDispatch(tableName, true);
        }, this.options.maxWaitMs);
        /*
         * Never keep the process alive just for a pending flush timer —
         * graceful shutdown drains buffers explicitly.
         */
        buffer.timer.unref?.();
      }

      return { flushed };
    } finally {
      this.acceptingSubmits--;
    }
  }

  /** Force-flush everything buffered and wait for all in-flight inserts to settle. */
  public async flushAll(): Promise<void> {
    /*
     * Dispatch promises never reject (failures are routed to submission
     * acks), so a plain all() is safe. Re-cut on EVERY pass: a submit
     * parked in waitForCapacity() resumes when a completing dispatch
     * releases capacity — scheduled BEFORE the dispatch promise's own
     * reactions — and buffers its rows WITHOUT creating a dispatch when
     * they are below maxBatchRows (its flush timer is unref'd and will
     * never fire before process exit). Waiting on inFlightDispatches alone
     * would therefore return with those rows stranded. Exit only when a
     * fresh cut pass leaves nothing in flight and no submit is still
     * mid-acceptance; the microtask yield lets a not-yet-buffered submit
     * (parked only on waitForCapacity's fast-path await) land its rows so
     * the next pass picks them up.
     */
    for (;;) {
      for (const tableName of Array.from(this.buffers.keys())) {
        this.cutAndDispatch(tableName, true);
      }

      if (this.inFlightDispatches.size > 0) {
        await Promise.all(Array.from(this.inFlightDispatches));
        continue;
      }

      if (this.acceptingSubmits === 0) {
        return;
      }

      await Promise.resolve();
    }
  }

  private registerShutdownHandlerOnce(): void {
    if (this.shutdownHandlerRegistered) {
      return;
    }
    this.shutdownHandlerRegistered = true;
    GracefulShutdown.registerHandler(
      "TelemetryFanInWriter",
      ShutdownPriority.Buffers,
      async () => {
        await this.flushAll();
      },
    );
  }

  private hasPendingCapacity(): boolean {
    if (this.pendingRows >= this.options.maxPendingRows) {
      return false;
    }
    const maxPendingBytes: number | undefined = this.options.maxPendingBytes;
    if (
      typeof maxPendingBytes === "number" &&
      maxPendingBytes > 0 &&
      this.pendingBytes >= maxPendingBytes
    ) {
      return false;
    }
    return true;
  }

  private async waitForCapacity(
    rowCount: number,
    byteCount: number,
  ): Promise<void> {
    /*
     * Reserve before yielding: concurrent submitters otherwise all observe
     * the same available capacity and buffer their rows after the await,
     * multiplying the memory limit by the number of submitters. Keep whole
     * submissions intact: one submission may cross the high-water mark,
     * but every later submission waits until pending rows and bytes fall
     * below their caps.
     */
    if (this.hasPendingCapacity()) {
      this.pendingRows += rowCount;
      this.pendingBytes += byteCount;
      return;
    }

    await new Promise<void>((resolve: () => void) => {
      this.capacityWaiters.add({ rowCount, byteCount, resolve });
    });
  }

  private releaseCapacity(): void {
    /*
     * Transfer capacity to FIFO waiters before waking them. Only admitted
     * callers resume, so completing an insert does not wake the entire
     * backlog to compete for the same capacity again.
     * Set keeps FIFO order and releases each waiter without shifting the
     * remaining queue or retaining consumed entries.
     */
    for (const waiter of this.capacityWaiters) {
      if (!this.hasPendingCapacity()) {
        break;
      }
      this.pendingRows += waiter.rowCount;
      this.pendingBytes += waiter.byteCount;
      this.capacityWaiters.delete(waiter);
      waiter.resolve();
    }
  }

  private async acquireInsertSlot(): Promise<void> {
    while (this.activeInserts >= this.options.maxConcurrentInserts) {
      await new Promise<void>((resolve: () => void) => {
        this.insertSlotWaiters.push(resolve);
      });
    }
    this.activeInserts++;
  }

  private releaseInsertSlot(): void {
    this.activeInserts--;
    const next: (() => void) | undefined = this.insertSlotWaiters.shift();
    if (next) {
      next();
      return;
    }

    /*
     * No batch was waiting for the slot: hand it to the table that has been
     * due longest, with every row it gathered meanwhile.
     */
    for (const tableName of this.tablesWaitingForSlot) {
      this.cutAndDispatch(tableName, true);
      return;
    }
  }

  /*
   * Whether a batch cut now would get an insert slot straight away. (Cut
   * batches queue for a slot only while every slot is taken.)
   */
  private hasFreeInsertSlot(): boolean {
    return this.activeInserts < this.options.maxConcurrentInserts;
  }

  // Whether flushAtSubmissions submissions wait in the buffers.
  private isFlushDue(): boolean {
    const flushAtSubmissions: number | undefined =
      this.options.flushAtSubmissions;

    return (
      typeof flushAtSubmissions === "number" &&
      flushAtSubmissions > 0 &&
      this.bufferedSubmissions >= flushAtSubmissions
    );
  }

  /*
   * flushAtSubmissions submissions wait in the buffers, so as many jobs
   * hold worker slots: every table that has rows is due, since a job waits
   * for all of its own.
   */
  private flushDueTables(): void {
    for (const [tableName, buffer] of this.buffers) {
      this.flushDueTable(tableName, buffer);
    }
  }

  /*
   * A due table goes now when an insert slot is free for it. Otherwise
   * every slot is busy - ClickHouse is slow, or the pod is inserting a lot -
   * and cutting it now would only queue a thin batch behind them: it keeps
   * gathering rows and goes with the next slot that frees
   * (releaseInsertSlot), or at maxWaitMs.
   */
  private flushDueTable(tableName: string, buffer: TableBuffer): void {
    if (buffer.rowCount === 0 || buffer.waitsForSlot) {
      return;
    }

    if (this.hasFreeInsertSlot()) {
      this.cutAndDispatch(tableName, true);
      return;
    }

    buffer.waitsForSlot = true;
    this.tablesWaitingForSlot.add(tableName);
  }

  /*
   * Cut batches from a table buffer and dispatch them. When `drain` is false,
   * only full batches (>= maxBatchRows) are cut — the remainder keeps waiting
   * for more rows or the timer. When true, everything goes.
   *
   * A batch is a FIFO run of WHOLE submissions packed up to maxBatchRows
   * (a single oversized submission forms its own batch), so an insert failure
   * maps 1:1 onto the submissions it contained.
   */
  /*
   * Batch size for one table: its override if it has one, the global
   * maxBatchRows otherwise. A non-positive override is ignored rather than
   * honoured, because a zero would make cutAndDispatch spin.
   */
  private getMaxBatchRows(tableName: string): number {
    const override: number | undefined =
      this.options.maxBatchRowsByTable?.[tableName];

    if (typeof override === "number" && override > 0) {
      return override;
    }

    return this.options.maxBatchRows;
  }

  private cutAndDispatch(tableName: string, drain: boolean): void {
    const buffer: TableBuffer | undefined = this.buffers.get(tableName);
    if (!buffer) {
      return;
    }

    const maxBatchRows: number = this.getMaxBatchRows(tableName);
    const maxBatchBytes: number | undefined = this.options.maxBatchBytes;
    const hasMaxBatchBytes: boolean =
      typeof maxBatchBytes === "number" && maxBatchBytes > 0;

    while (
      buffer.rowCount >= maxBatchRows ||
      (hasMaxBatchBytes && buffer.byteCount >= maxBatchBytes!) ||
      (drain && buffer.rowCount > 0)
    ) {
      const batch: Array<PendingSubmission> = [];
      let batchRows: number = 0;
      let batchBytes: number = 0;

      while (buffer.submissions.length > 0) {
        const next: PendingSubmission = buffer.submissions[0]!;
        if (
          batch.length > 0 &&
          (batchRows + next.rowCount > maxBatchRows ||
            (hasMaxBatchBytes &&
              batchBytes + next.estimatedBytes > maxBatchBytes!))
        ) {
          break;
        }
        buffer.submissions.shift();
        this.bufferedSubmissions--;
        batch.push(next);
        batchRows += next.rowCount;
        batchBytes += next.estimatedBytes;
        if (
          batchRows >= maxBatchRows ||
          (hasMaxBatchBytes && batchBytes >= maxBatchBytes!)
        ) {
          break;
        }
      }

      if (batch.length === 0) {
        break;
      }

      buffer.rowCount -= batchRows;
      buffer.byteCount -= batchBytes;

      const dispatch: Promise<void> = this.dispatchInsert(
        buffer.target,
        tableName,
        batch,
        batchRows,
        batchBytes,
      );
      this.inFlightDispatches.add(dispatch);
      dispatch.finally(() => {
        this.inFlightDispatches.delete(dispatch);
      });
    }

    if (buffer.rowCount === 0) {
      if (buffer.timer) {
        clearTimeout(buffer.timer);
        buffer.timer = null;
      }

      buffer.waitsForSlot = false;
      this.tablesWaitingForSlot.delete(tableName);
    }
  }

  /*
   * Insert one batch while holding a single insert slot. Untokened
   * submissions - every telemetry job's - are merged into one insert under
   * a minted per-batch token; a submission that names a token of its own
   * (the writer tier's) is inserted INDIVIDUALLY under it. ClickHouse sees
   * neither token: the inserts are async, and an async insert is sent
   * without one (#11536) - a token there dedups a whole Distributed flush
   * under its first entry's, which is how a reused token could silently
   * drop other jobs' rows.
   *
   * The tokened inserts run sequentially within this one slot, so the
   * per-pod concurrency cap — the property that fixes the
   * max_concurrent_queries incident — is unaffected.
   *
   * Never rejects — outcomes are routed to the submissions' acks.
   */
  private dispatchInsert(
    target: FanInInsertTarget,
    tableName: string,
    batch: Array<PendingSubmission>,
    batchRows: number,
    batchBytes: number,
  ): Promise<void> {
    const startNs: bigint = process.hrtime.bigint();
    try {
      AppMetrics.getFanInBatchRows().record(batchRows, {
        "db.collection.name": tableName,
      });
      if (batchBytes > 0) {
        AppMetrics.getFanInBatchBytes().record(batchBytes, {
          "db.collection.name": tableName,
        });
      }
    } catch {
      // Metrics must never disrupt fan-in dispatch.
    }

    const recordFlushOutcome: (failedGroups: number) => void = (
      failedGroups: number,
    ): void => {
      try {
        const durationMs: number =
          Number(process.hrtime.bigint() - startNs) / 1e6;
        const attrs: Record<string, string> = {
          "db.collection.name": tableName,
          outcome: failedGroups === 0 ? "success" : "failure",
        };
        AppMetrics.getFanInFlushCounter().add(1, attrs);
        AppMetrics.getFanInFlushDuration().record(durationMs, attrs);
      } catch {
        // Metrics must never disrupt fan-in completion.
      }
    };

    /*
     * Isolate TelemetryContext when creating and running the multi-tenant
     * batch span so synchronous cuts triggered from inside one job's submit()
     * never stamp that single job's projectId/requestId onto the shared batch
     * span or its logs.
     */
    return TelemetryContext.runWithIsolatedContext(
      {
        [UNIT_OF_WORK_ATTRIBUTE_KEY]: UnitOfWork.WorkerJob,
        [COMPONENT_ATTRIBUTE_KEY]: TelemetryComponent.Worker,
      },
      (): Promise<void> => {
        const batchSpan: Span | undefined = startBatchSpan(
          tableName,
          batch,
          batchRows,
          batchBytes,
        );

        if (!batchSpan) {
          return this.insertBatch(
            target,
            tableName,
            batch,
            batchRows,
            batchBytes,
          ).then((failedGroups: number): void => {
            recordFlushOutcome(failedGroups);
          });
        }

        /*
         * The batch's own trace, not the trace of whichever job's submit or
         * timer happened to cut it: the inserts below are made for every job in
         * it.
         */
        return OpenTelemetryAPI.context
          .with(OpenTelemetryAPI.trace.setSpan(ROOT_CONTEXT, batchSpan), () => {
            return this.insertBatch(
              target,
              tableName,
              batch,
              batchRows,
              batchBytes,
            );
          })
          .then((failedGroups: number): void => {
            recordFlushOutcome(failedGroups);
            if (failedGroups > 0) {
              batchSpan.setStatus({
                code: SpanStatusCode.ERROR,
                message: `${failedGroups} insert(s) into ${tableName} failed`,
              });
            }
            batchSpan.end();
          });
      },
    );
  }

  /*
   * Never rejects: outcomes are routed to the submissions' acks. Resolves
   * with the number of token groups that could not be inserted.
   */
  private async insertBatch(
    target: FanInInsertTarget,
    tableName: string,
    batch: Array<PendingSubmission>,
    batchRows: number,
    batchBytes: number,
  ): Promise<number> {
    await this.acquireInsertSlot();

    let failedGroups: number = 0;

    try {
      /*
       * Untokened submissions, and coalesced ones per settings, go in one
       * insert each: one per body they can share (insertBodyKeyOf).
       */
      const untokenedByBody: Map<string, Array<PendingSubmission>> = new Map();
      const coalescedBySettings: Map<
        string,
        Array<PendingSubmission>
      > = new Map();

      for (const submission of batch) {
        if (submission.dedupToken && !submission.coalesce) {
          const inserted: boolean = await this.insertGroupWithRetry(
            target,
            tableName,
            [submission],
            submission.dedupToken,
          );
          if (!inserted) {
            failedGroups++;
          }
        } else if (submission.coalesce) {
          const settingsKey: string = `${canonicalizeClickhouseSettings(
            submission.clickhouseSettings,
          )}\u0000${insertBodyKeyOf(submission)}`;
          let group: Array<PendingSubmission> | undefined =
            coalescedBySettings.get(settingsKey);
          if (!group) {
            group = [];
            coalescedBySettings.set(settingsKey, group);
          }
          group.push(submission);
        } else {
          const bodyKey: string = insertBodyKeyOf(submission);
          let group: Array<PendingSubmission> | undefined =
            untokenedByBody.get(bodyKey);
          if (!group) {
            group = [];
            untokenedByBody.set(bodyKey, group);
          }
          group.push(submission);
        }
      }

      for (const group of coalescedBySettings.values()) {
        const groupToken: string =
          group.length === 1 && group[0]!.dedupToken
            ? group[0]!.dedupToken
            : `fanin:${tableName}:${UUID.generateTimeOrdered()}`;
        const inserted: boolean = await this.insertGroupWithRetry(
          target,
          tableName,
          group,
          groupToken,
        );
        if (!inserted) {
          failedGroups++;
        }
      }

      for (const untokened of untokenedByBody.values()) {
        const inserted: boolean = await this.insertGroupWithRetry(
          target,
          tableName,
          untokened,
          `fanin:${tableName}:${UUID.generateTimeOrdered()}`,
        );
        if (!inserted) {
          failedGroups++;
        }
      }
    } finally {
      this.pendingRows -= batchRows;
      this.pendingBytes -= batchBytes;
      this.releaseCapacity();
      this.releaseInsertSlot();
    }

    return failedGroups;
  }

  /*
   * Insert one token group, retrying transient failures with full-jitter
   * exponential backoff and the SAME dedup token, which the transport
   * carries to the writer tier. ClickHouse never sees it on these async
   * inserts (#11536), so an ambiguous failure (timeout, connection reset)
   * whose rows actually landed lands again on the retry - rather than a
   * retry dropping a whole flush of other groups' rows. The insert slot is
   * held across the quick retries' backoff sleeps on purpose: when
   * ClickHouse is saturated, offering it MORE concurrent load from this pod
   * is the failure mode this component exists to prevent. A group ClickHouse
   * still refuses after them is held (HOLD, DON'T DROP), waiting without the
   * slot. Never rejects — outcomes are routed to the group's acks, so one
   * group's definitive failure does not fail the batch's other groups.
   * Resolves with whether the group was inserted.
   *
   * ClickHouse refuses a whole insert for one row it cannot read (a value
   * not of its column's type; a line that is not JSON it parses), storing
   * none of it. So a group of several submissions refused for its rows is
   * inserted again a submission at a time, under the one insert slot it
   * holds, and only the submissions that carry such a row fail: a worker
   * whose NDJSON passed the writer's framing check but not ClickHouse
   * (#12220) - or a job whose rows are not what its table takes - no longer
   * fails every other worker's or job's rows that were merged with it.
   *
   * And a group ClickHouse refused for its flush's rows falling in too many
   * partitions (isTooManyPartitionsError, #12221) is inserted again at once,
   * synchronously, with up to TOO_MANY_PARTITIONS_RETRY_MAX_PARTITIONS
   * (`partitionsLifted`): never held, and merged with no other insert, so
   * neither another client's back-filled rows nor its own fail it again.
   * Refused for its own rows falling in more partitions even than that, a
   * group of several submissions is inserted a submission at a time, as for
   * a row ClickHouse cannot read, and only those submissions fail.
   */
  private async insertGroupWithRetry(
    target: FanInInsertTarget,
    tableName: string,
    group: Array<PendingSubmission>,
    dedupToken: string,
    partitionsLifted: boolean = false,
  ): Promise<boolean> {
    let rowCount: number = 0;
    for (const submission of group) {
      rowCount += submission.rowCount;
    }

    /*
     * Lines a worker wrote (submitLines, #12220) go to ClickHouse as they
     * came, and the group's other submissions' rows are written as lines
     * beside them: nothing parsed and written again. Compact lines (#12225)
     * go as they came under their names line, when every submission of the
     * group is compact lines under the same one, as insertBatch groups
     * them. A transport, or a target that inserts only rows, is handed the
     * group's rows, the lines' parsed. Any of these is built on the first
     * try, inside it: a row that cannot be written fails the group as an
     * insert that failed, kept for its retries.
     */
    const compactNames: Buffer | null = compactNamesOf(group);
    const insertsCompactLines: boolean =
      compactNames !== null &&
      !this.insertTransport &&
      typeof target.insertJsonCompactLines === "function";
    const insertsLines: boolean =
      compactNames === null &&
      !this.insertTransport &&
      typeof target.insertJsonEachRowLines === "function" &&
      group.some((submission: PendingSubmission): boolean => {
        return submission.lines !== null;
      });
    let groupRows: Array<JSONObject> | null = null;
    let groupLines: JsonEachRowLines | null = null;
    let groupCompactLines: JsonCompactEachRowLines | null = null;

    const getRows: () => Array<JSONObject> = (): Array<JSONObject> => {
      if (groupRows) {
        return groupRows;
      }

      const rows: Array<JSONObject> = [];
      for (const submission of group) {
        for (const row of submission.rows ?? decodeLines(submission.lines!)) {
          rows.push(row);
        }
      }

      groupRows = rows;
      return rows;
    };

    const getLines: () => JsonEachRowLines = (): JsonEachRowLines => {
      if (groupLines) {
        return groupLines;
      }

      const chunks: Array<Buffer> = [];
      let byteLength: number = 0;
      for (const submission of group) {
        const lines: JsonEachRowLines =
          submission.lines && !isJsonCompactEachRowLines(submission.lines)
            ? submission.lines
            : JsonEachRowBody.toLines(
                submission.rows ?? decodeLines(submission.lines!),
              );
        for (const chunk of lines.chunks) {
          chunks.push(chunk);
        }
        byteLength += lines.byteLength;
      }

      groupLines = {
        chunks: chunks,
        rowCount: rowCount,
        byteLength: byteLength,
      };
      return groupLines;
    };

    const getCompactLines: () => JsonCompactEachRowLines =
      (): JsonCompactEachRowLines => {
        if (groupCompactLines) {
          return groupCompactLines;
        }

        const chunks: Array<Buffer> = [];
        let byteLength: number = 0;
        for (const submission of group) {
          const lines: JsonCompactEachRowLines =
            submission.lines as JsonCompactEachRowLines;
          for (const chunk of lines.chunks) {
            chunks.push(chunk);
          }
          byteLength += lines.byteLength;
        }

        groupCompactLines = {
          names: compactNames!,
          chunks: chunks,
          rowCount: rowCount,
          byteLength: byteLength,
        };
        return groupCompactLines;
      };

    const clickhouseSettings: ClickHouseSettings | undefined =
      group[0]?.clickhouseSettings;
    /*
     * A transport hands the submission's own settings on: the writer tier
     * that receives them inserts through a writer of its own, which adds
     * its insertClickhouseSettings there.
     */
    /*
     * Async, said outright: an async insert is sent without the group's
     * token (getInsertJsonRowsSettings, #11536). Through the Distributed
     * table a token on an async insert dedups a whole flush under its first
     * entry's token, so a retry that led a later flush would drop the other
     * groups' rows in it; without one, a retry after an ambiguous failure
     * may land twice instead.
     */
    const directInsertSettings: ClickHouseSettings = {
      async_insert: 1,
      ...(this.options.insertClickhouseSettings || {}),
      ...(clickhouseSettings || {}),
      ...(partitionsLifted ? PARTITIONS_LIFTED_SETTINGS : {}),
    };
    const sleep: (ms: number) => Promise<void> =
      this.options.sleep ??
      ((ms: number): Promise<void> => {
        return Sleep.sleep(ms);
      });
    const now: () => number = this.options.now ?? Date.now;

    /*
     * HOLD, DON'T DROP: a group whose every submission may be held is held
     * once ClickHouse has refused it for overload (or been out of reach)
     * through its quick retries - or at once when another insert into the
     * table is already held - for up to holdMaxMs.
     */
    const holdMaxMs: number = Math.max(0, this.options.holdMaxMs ?? 0);
    const mayHold: boolean =
      holdMaxMs > 0 &&
      group.every((submission: PendingSubmission): boolean => {
        return submission.mayBeHeld;
      });
    const holdRetryMaxDelayMs: number = Math.max(
      1,
      this.options.holdRetryMaxDelayMs ?? DEFAULT_FANIN_HOLD_RETRY_MAX_DELAY_MS,
    );

    let lastError: unknown = null;
    let attemptsMade: number = 0;
    let heldSinceMs: number | null = null;
    let interrupted: boolean = false;
    // The insert slot is let go of while a held insert waits.
    let slotReleased: boolean = false;

    try {
      for (let attempt: number = 1; ; attempt++) {
        attemptsMade = attempt;
        try {
          if (this.insertTransport) {
            await this.insertTransport(target, getRows(), {
              dedupToken,
              clickhouseSettings,
              submissionRowCounts: group.map(
                (submission: PendingSubmission): number => {
                  return submission.rowCount;
                },
              ),
            });
          } else if (insertsCompactLines) {
            await target.insertJsonCompactLines!(getCompactLines(), {
              dedupToken,
              clickhouseSettings: directInsertSettings,
            });
          } else if (insertsLines) {
            await target.insertJsonEachRowLines!(getLines(), {
              dedupToken,
              clickhouseSettings: directInsertSettings,
            });
          } else {
            await target.insertJsonRows(getRows(), {
              dedupToken,
              clickhouseSettings: directInsertSettings,
            });
          }

          for (const submission of group) {
            submission.resolveAck();
          }
          // ClickHouse takes the table's inserts again (#12765).
          TelemetryInsertRefusals.clear(tableName);
          if (heldSinceMs !== null) {
            logger.info(
              `TelemetryFanInWriter: ClickHouse took the held insert into ${tableName} (${rowCount} rows) on attempt ${attempt}, after holding it for ${Math.round(
                (now() - heldSinceMs) / 1000,
              )}s.`,
            );
          } else if (attempt > 1) {
            logger.info(
              `TelemetryFanInWriter: insert into ${tableName} (${rowCount} rows) succeeded on attempt ${attempt}.`,
            );
          }
          return true;
        } catch (err) {
          lastError = err;

          const isRetryable: boolean = isRetryableInsertError(err);

          /*
           * Refused for overload, or out of reach, twice in a row: ClickHouse
           * is pushing back, and the autoscaler is to stop scaling workers on
           * the telemetry waiting for it (TelemetryInsertBackpressure). Not
           * on the first: one blip that a retry gets past says nothing.
           */
          if (isRetryable && (attempt >= 2 || heldSinceMs !== null)) {
            TelemetryInsertBackpressure.record();
          }

          if (!isRetryable) {
            /*
             * A read-only table, a full disk, Keeper out of reach, a
             * password ClickHouse no longer takes: kept for OneUptime
             * Health to say (TelemetryInsertRefusals, #12765), as nothing
             * else would. Any other error marks nothing.
             */
            TelemetryInsertRefusals.record({
              tableName: tableName,
              error: err,
            });
            break;
          }

          if (heldSinceMs === null) {
            const quickRetriesSpent: boolean =
              attempt >= this.options.retryMaxAttempts;
            const tableIsHeld: boolean =
              (this.heldInsertsByTable.get(tableName) || 0) > 0;

            if (mayHold && (quickRetriesSpent || tableIsHeld)) {
              if (this.isShuttingDown()) {
                interrupted = true;
                break;
              }

              heldSinceMs = now();
              this.heldInsertsByTable.set(
                tableName,
                (this.heldInsertsByTable.get(tableName) || 0) + 1,
              );
              logger.warn(
                `TelemetryFanInWriter: ClickHouse keeps refusing inserts into ${tableName}; holding ${rowCount} rows from ${group.length} submission(s) and trying again for up to ${Math.round(
                  holdMaxMs / 60_000,
                )}\u00a0min instead of dropping them: ${
                  err instanceof Error ? err.message : String(err)
                }`,
                { tableName, rows: rowCount, attempt },
              );
            } else if (quickRetriesSpent) {
              break;
            }
          } else if (now() - heldSinceMs >= holdMaxMs) {
            break;
          } else if (this.isShuttingDown()) {
            interrupted = true;
            break;
          }

          const isHeld: boolean = heldSinceMs !== null;
          const expDelay: number = Math.min(
            isHeld ? holdRetryMaxDelayMs : this.options.retryMaxDelayMs,
            this.options.retryBaseDelayMs * Math.pow(2, attempt - 1),
          );
          const jitteredDelay: number = Math.ceil(Math.random() * expDelay);
          try {
            AppMetrics.getFanInRetryCounter().add(1, {
              "db.collection.name": tableName,
              ...(isHeld ? { "oneuptime.fanin.held": "true" } : {}),
            });
          } catch {
            // Ignore metric errors on retry path.
          }

          if (!isHeld) {
            logger.warn(
              `TelemetryFanInWriter: transient insert failure on ${tableName} (${rowCount} rows, attempt ${attempt}/${this.options.retryMaxAttempts}); retrying with the same dedup token in ${jitteredDelay}ms: ${err instanceof Error ? err.message : String(err)}`,
              { tableName, rows: rowCount, attempt },
            );
            await sleep(jitteredDelay);
            continue;
          }

          logger.debug(
            `TelemetryFanInWriter: insert into ${tableName} (${rowCount} rows) still refused on attempt ${attempt}; holding it, next try in ${jitteredDelay}ms.`,
          );

          /*
           * A held insert waits without its insert slot, so inserts into
           * tables ClickHouse still takes go on meanwhile. It takes a slot
           * again before it tries, so this pod still sends no more than
           * maxConcurrentInserts at once.
           */
          this.releaseInsertSlot();
          slotReleased = true;

          if (await this.sleepUnlessShuttingDown(jitteredDelay)) {
            interrupted = true;
            break;
          }

          await this.acquireInsertSlot();
          slotReleased = false;
        }
      }

      /*
       * Its flush's rows fell in too many partitions (#12221): the group is
       * inserted again, synchronously, with more; and refused so still, a
       * submission at a time. A transport's writer does that itself.
       */
      const tooManyPartitions: boolean =
        !interrupted &&
        !this.insertTransport &&
        isTooManyPartitionsError(lastError) &&
        (!partitionsLifted || group.length > 1);

      if (
        tooManyPartitions ||
        (!interrupted && group.length > 1 && isRowDataError(lastError))
      ) {
        // No longer held: tried again otherwise.
        if (heldSinceMs !== null) {
          this.stopHolding(tableName);
          heldSinceMs = null;
        }

        if (tooManyPartitions && !partitionsLifted) {
          return await this.insertWithPartitionsLifted(
            target,
            tableName,
            group,
            rowCount,
            dedupToken,
            lastError,
          );
        }

        return await this.insertEachOnItsOwn(
          target,
          tableName,
          group,
          dedupToken,
          lastError,
          partitionsLifted,
        );
      }

      const finalError: FanInInsertError = interrupted
        ? new FanInHoldInterruptedError({
            tableName,
            attempts: attemptsMade,
            cause: lastError,
          })
        : new FanInInsertError({
            tableName,
            attempts: attemptsMade,
            cause: lastError,
          });

      if (interrupted) {
        logger.info(
          `TelemetryFanInWriter: shutting down; handing ${group.length} submission(s) of a held insert into ${tableName} (${rowCount} rows) back to their jobs, to be stored by a worker that keeps running.`,
        );
      } else {
        logger.error(
          `TelemetryFanInWriter: giving up on insert into ${tableName} (${rowCount} rows)${
            heldSinceMs !== null
              ? ` after holding it for ${Math.round((now() - heldSinceMs) / 1000)}s`
              : ""
          }; failing ${group.length} submission(s).`,
        );
        logger.error(finalError);
      }

      for (const submission of group) {
        submission.rejectAck(finalError);
      }

      return false;
    } finally {
      if (heldSinceMs !== null) {
        this.stopHolding(tableName);
      }

      /*
       * The batch lets go of the slot it was inserted under once its groups
       * are done (insertBatch), so a group that let go of it while held
       * takes it back - after its submissions heard their outcome, so a
       * shutdown never waits on a slot to hand jobs back.
       */
      if (slotReleased) {
        await this.acquireInsertSlot();
      }
    }
  }

  // One insert into the table fewer is held.
  private stopHolding(tableName: string): void {
    const stillHeld: number = (this.heldInsertsByTable.get(tableName) || 1) - 1;

    if (stillHeld > 0) {
      this.heldInsertsByTable.set(tableName, stillHeld);
    } else {
      this.heldInsertsByTable.delete(tableName);
    }
  }

  /*
   * A group ClickHouse refused for its flush's rows falling in too many
   * partitions (#12221), inserted again at once, synchronously, with up to
   * TOO_MANY_PARTITIONS_RETRY_MAX_PARTITIONS, under the insert slot it holds
   * (insertGroupWithRetry). Its rows are counted, by table. Resolves with
   * whether every submission was inserted.
   */
  private async insertWithPartitionsLifted(
    target: FanInInsertTarget,
    tableName: string,
    group: Array<PendingSubmission>,
    rowCount: number,
    dedupToken: string,
    refusal: unknown,
  ): Promise<boolean> {
    logger.warn(
      `TelemetryFanInWriter: ClickHouse refused an insert into ${tableName} (${rowCount} rows from ${group.length} submission(s)) whose flush's rows fall in more partitions - days of event time - than one insert may write; inserting them again on their own, synchronously, with up to ${TOO_MANY_PARTITIONS_RETRY_MAX_PARTITIONS}: ${
        refusal instanceof Error ? refusal.message : String(refusal)
      }`,
      { tableName, rows: rowCount, submissions: group.length },
    );

    try {
      AppMetrics.getFanInTooManyPartitionsRowsCounter().add(rowCount, {
        "db.collection.name": tableName,
      });
    } catch {
      // Ignore metric errors on this path.
    }

    return await this.insertGroupWithRetry(
      target,
      tableName,
      group,
      dedupToken,
      true,
    );
  }

  /*
   * The submissions of a group ClickHouse refused for a row it cannot read -
   * or, inserted with partitionsLifted, for its rows' falling in too many
   * partitions even so - each inserted on its own, one after another under
   * the insert slot the group holds (insertGroupWithRetry). Resolves with
   * whether every one was inserted.
   */
  private async insertEachOnItsOwn(
    target: FanInInsertTarget,
    tableName: string,
    group: Array<PendingSubmission>,
    dedupToken: string,
    refusal: unknown,
    partitionsLifted: boolean,
  ): Promise<boolean> {
    logger.warn(
      `TelemetryFanInWriter: ClickHouse refused an insert into ${tableName} that merged ${group.length} submissions for ${
        isTooManyPartitionsError(refusal)
          ? "rows falling in too many partitions"
          : "a row it cannot read"
      }; inserting each on its own, so only those with such rows fail: ${
        refusal instanceof Error ? refusal.message : String(refusal)
      }`,
      { tableName, submissions: group.length },
    );

    let allInserted: boolean = true;

    for (let index: number = 0; index < group.length; index++) {
      const submission: PendingSubmission = group[index]!;
      const inserted: boolean = await this.insertGroupWithRetry(
        target,
        tableName,
        [submission],
        submission.dedupToken || `${dedupToken}#${index}`,
        partitionsLifted,
      );

      if (!inserted) {
        allInserted = false;
      }
    }

    return allInserted;
  }

  // Whether the process is shutting down (GracefulShutdown, or a test's).
  private isShuttingDown(): boolean {
    return this.options.isShuttingDown
      ? this.options.isShuttingDown()
      : GracefulShutdown.isInProgress();
  }

  /*
   * Waits `ms`, or less when the process starts shutting down meanwhile.
   * Resolves with whether it is shutting down.
   */
  private async sleepUnlessShuttingDown(ms: number): Promise<boolean> {
    const sleep: (ms: number) => Promise<void> =
      this.options.sleep ??
      ((sleepMs: number): Promise<void> => {
        return Sleep.sleep(sleepMs);
      });
    const whenShuttingDown: Promise<void> = this.options.whenShuttingDown
      ? this.options.whenShuttingDown()
      : GracefulShutdown.whenStarted();

    let shuttingDown: boolean = false;

    await Promise.race([
      sleep(ms),
      whenShuttingDown.then((): void => {
        shuttingDown = true;
      }),
    ]);

    return shuttingDown || this.isShuttingDown();
  }

  // For tests and gauges: how many inserts into each table are held.
  public getHeldInsertCounts(): Record<string, number> {
    const counts: Record<string, number> = {};
    for (const [table, count] of this.heldInsertsByTable) {
      writeOwnValue(counts, table, count);
    }
    return counts;
  }
}

/*
 * A traced submission's span, from submit() until its ack: a child of the
 * submitter's active span. None outside a trace, inside one that is not
 * kept (TraceSampling), or when spans are not exported - and a batch of
 * submissions none of which is traced gets no span either.
 */
function startSubmissionSpan(
  tableName: string,
  rowCount: number,
  dedupToken?: string | undefined,
  byteCount?: number | undefined,
): Span | undefined {
  if (
    !Telemetry.isSpanExportEnabled() ||
    !OpenTelemetryAPI.trace.getActiveSpan()?.isRecording()
  ) {
    return undefined;
  }

  return Telemetry.getTracer().startSpan(
    `TelemetryFanInWriter.submit ${tableName}`,
    {
      attributes: {
        "oneuptime.fanin.table": tableName,
        "oneuptime.fanin.rows": rowCount,
        ...(byteCount && byteCount > 0
          ? { "oneuptime.fanin.bytes": byteCount }
          : {}),
        ...(dedupToken ? { "oneuptime.fanin.token": dedupToken } : {}),
      },
    },
  );
}

/*
 * Ends a submission's span when its ack settles. A failure is ERROR status
 * and the message, never an "exception" event: the job awaiting the ack
 * reports the error itself.
 */
function endSubmissionSpan(span: Span | undefined, error?: Error): void {
  if (!span) {
    return;
  }

  try {
    if (error) {
      span.setStatus({
        code: SpanStatusCode.ERROR,
        message: error.message.slice(0, 500),
      });
    }
  } catch {
    // An unreadable error still ends the span.
  }

  span.end();
}

/*
 * A batch's span, a trace of its own that links to the submissions in it -
 * and each of those, now, to it. None when no submission in it was traced.
 */
function startBatchSpan(
  tableName: string,
  batch: Array<PendingSubmission>,
  batchRows: number,
  batchBytes?: number | undefined,
): Span | undefined {
  const tracedSubmissions: Array<PendingSubmission> = batch.filter(
    (submission: PendingSubmission): boolean => {
      return submission.span !== undefined;
    },
  );

  if (tracedSubmissions.length === 0 || !Telemetry.isSpanExportEnabled()) {
    return undefined;
  }

  const links: Array<Link> = tracedSubmissions
    .slice(0, MAX_BATCH_SPAN_LINKS)
    .map((submission: PendingSubmission): Link => {
      return { context: submission.span!.spanContext() };
    });

  const batchSpan: Span = Telemetry.getTracer().startSpan(
    `TelemetryFanInWriter.insert ${tableName}`,
    {
      root: true,
      links: links,
      attributes: {
        "oneuptime.fanin.table": tableName,
        "oneuptime.fanin.rows": batchRows,
        ...(batchBytes && batchBytes > 0
          ? { "oneuptime.fanin.bytes": batchBytes }
          : {}),
        "oneuptime.fanin.submissions": batch.length,
      },
    },
  );

  for (const submission of tracedSubmissions) {
    submission.span!.addEvent("fanin.batched");
    submission.span!.addLink({ context: batchSpan.spanContext() });
  }

  return batchSpan;
}

/*
 * Register a durability ack on a job's pending-ack list, wrapped in the
 * service's storage error class and pre-observed: a mid-job batch failure
 * would otherwise reject the stored promise long before the job's final
 * `await Promise.all(pendingAcks)` reaches it, firing the process-level
 * unhandledRejection logger once per ack. The no-op catch marks the promise
 * handled without swallowing anything — the rejection is still delivered at
 * the job's await point, failing the job so BullMQ retries the payload.
 */
export function pushObservedAck(
  pendingAcks: Array<Promise<void>>,
  flushed: Promise<void>,
  wrapError: (err: Error) => Error,
): void {
  const ack: Promise<void> = flushed.catch((error: Error) => {
    const wrapped: Error = wrapError(error);

    /*
     * The job reads what the writer said (a held insert interrupted by
     * shutdown, ClickHouse still refusing) through the wrapper's chain.
     */
    if (
      wrapped !== error &&
      (wrapped as { cause?: unknown }).cause === undefined
    ) {
      (wrapped as { cause?: unknown }).cause = error;
    }

    throw wrapped;
  });
  ack.catch(() => {
    // Pre-observed; delivered for real at the job's await point.
  });
  pendingAcks.push(ack);
}

const defaultWriter: TelemetryFanInWriter = new TelemetryFanInWriter(
  readFanInWriterOptionsFromEnv(),
);

export default defaultWriter;
