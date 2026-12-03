import ClusterKeyAuthorization from "../../Middleware/ClusterKeyAuthorization";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import { JSONObject } from "../../../Types/JSON";
import API from "../../../Utils/API";
import JsonEachRowBody, {
  JsonEachRowLines,
} from "../AnalyticsDatabase/JsonEachRowBody";
import logger from "../Logger";
import SecurityDataArrivals from "../SecurityEvent/SecurityDataArrivals";
import {
  FanInInsertTarget,
  FanInInsertTransport,
  TransientInsertError,
} from "./TelemetryFanInWriter";
import AppMetrics from "./AppMetrics";
import { type ClickHouseSettings } from "@clickhouse/client";
import zlib from "zlib";
import { promisify } from "util";

const gzipAsync: (input: Buffer) => Promise<Buffer> = promisify(zlib.gzip);
const TELEMETRY_WRITER_GZIP_THRESHOLD_BYTES: number = 4096;

/*
 * Worker-side client for the telemetry-writer tier.
 *
 * When TELEMETRY_WRITER_URL is set on a pod, its fan-in writer delivers
 * every token group as one HTTP POST to the writer tier instead of
 * inserting into ClickHouse itself. This decouples worker replica count
 * from ClickHouse INSERT concurrency: telemetry insert load on ClickHouse
 * is (writerReplicas × TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS) regardless
 * of how far the worker fleet scales out. (Reads and low-volume direct
 * inserts that never go through the fan-in writer still use this pod's own
 * ClickHouse pools.)
 *
 * Failure classification maps onto the fan-in writer's retry semantics:
 * every payload carries a token that is byte-identical across retries, and
 * any AMBIGUOUS outcome (network error, timeout, writer pod dying
 * mid-request) is classified transient and retried. The token labels the
 * group; ClickHouse never sees it on the writer tier's async insert
 * (#11536), so a retry of a payload that actually landed stores it again,
 * the trade every signal accepts rather than losing the rows. Only a
 * definitive verdict from the writer (2xx success, 4xx/500 permanent
 * failure) is treated as final.
 */

export const TELEMETRY_WRITER_INSERT_ROUTE: string = "/telemetry-writer/insert";

export function getTelemetryWriterUrl(): string | null {
  const raw: string | undefined = process.env["TELEMETRY_WRITER_URL"];
  const trimmed: string = (raw || "").trim();
  if (!trimmed) {
    return null;
  }
  // Normalize away a trailing slash so route concatenation is predictable.
  return trimmed.endsWith("/") ? trimmed.slice(0, -1) : trimmed;
}

export function isTelemetryWriterForwardingEnabled(): boolean {
  return getTelemetryWriterUrl() !== null;
}

export function getTelemetryWriterRequestTimeoutMs(): number {
  const raw: string | undefined =
    process.env["TELEMETRY_WRITER_REQUEST_TIMEOUT_MS"];
  const parsed: number = parseInt(raw || "", 10);
  /*
   * Generous (the writer holds the request until ClickHouse accepts the
   * rows, which under load includes its batching wait and retry loop) but
   * deliberately under the BullMQ job lock: the fan-in writer makes up to
   * 6 attempts, and 6 x 90s + ~8s backoff ≈ 9.2 min must stay inside
   * TELEMETRY_LOCK_DURATION_MS (10 min) — otherwise a saturated writer
   * tier stalls jobs into redelivery churn instead of failing them
   * cleanly for retry.
   */
  return !isNaN(parsed) && parsed > 0 ? parsed : 90_000;
}

export function getTelemetryWriterMaxBodyBytes(): number {
  const raw: string | undefined =
    process.env["TELEMETRY_WRITER_MAX_BODY_BYTES"];
  const parsed: number = parseInt(raw || "", 10);
  /*
   * Stay well under the writer route's 50 MB express.json limit (plus
   * headroom for headers/encoding). Bodies above this are split before
   * sending — a 413 would be classified permanent and drop rows.
   */
  return !isNaN(parsed) && parsed > 0 ? parsed : 30_000_000;
}

/*
 * Gzip compression for worker -> telemetry-writer HTTP POSTs is ON by default
 * (#11739): JSON telemetry batches typically compress 5-10x, dramatically
 * reducing internal cluster network bandwidth and writer-side socket read
 * time. Set TELEMETRY_WRITER_COMPRESS=false (or 0) to disable.
 */
export function isTelemetryWriterCompressionEnabled(): boolean {
  const raw: string = (process.env["TELEMETRY_WRITER_COMPRESS"] || "")
    .trim()
    .toLowerCase();
  return raw !== "false" && raw !== "0";
}

/*
 * ROWS POSTED AS NDJSON (#12220): a first line of JSON naming the table,
 * the token, the rows' count and the ClickHouse settings, then the rows as
 * the JSONEachRow lines ClickHouse takes (JsonEachRowBody.encode), which the
 * writer inserts as they came, parsing none (TelemetryWriterServer's
 * TelemetryWriterLinesInsertRequest). The bytes ClickHouse stores are the
 * ones the JSON envelope got it, the writer's JSON.parse and JSON.stringify
 * of every row gone.
 *
 * On by default; TELEMETRY_WRITER_NDJSON=false (or 0) posts the JSON
 * envelope, as every worker did before. A writer older than NDJSON refuses
 * it with 400, as JSON it cannot parse: the worker then posts the same rows
 * as the envelope, and every group as the envelope for
 * TELEMETRY_WRITER_NDJSON_RETRY_AFTER_MS, before it tries NDJSON again - so
 * through a rolling upgrade a mix of writers takes every worker's rows.
 */
export const TELEMETRY_WRITER_NDJSON_CONTENT_TYPE: string =
  "application/x-ndjson";

export const TELEMETRY_WRITER_NDJSON_RETRY_AFTER_MS: number = 5 * 60 * 1000;

// What a writer that reads no NDJSON answers it: JSON it cannot parse.
const NDJSON_REFUSED_STATUSES: Set<number> = new Set([400, 415]);

export function isTelemetryWriterNdjsonEnabled(): boolean {
  const raw: string = (process.env["TELEMETRY_WRITER_NDJSON"] || "")
    .trim()
    .toLowerCase();
  return raw !== "false" && raw !== "0";
}

// An NDJSON post's first line: what the JSON envelope says besides its rows.
export function encodeWriterNdjsonHeader(data: {
  tableName: string;
  dedupToken: string;
  rowCount: number;
  clickhouseSettings: ClickHouseSettings | undefined;
}): Buffer {
  return Buffer.from(
    JSON.stringify({
      tableName: data.tableName,
      dedupToken: data.dedupToken,
      rowCount: data.rowCount,
      ...(data.clickhouseSettings
        ? { clickhouseSettings: data.clickhouseSettings as JSONObject }
        : {}),
    }) + "\n",
    "utf8",
  );
}

export interface WriterPostResult {
  statusCode: number;
  errorMessage?: string | undefined;
}

export type WriterPostFn = (args: {
  url: string;
  body: JSONObject;
  timeoutMs: number;
}) => Promise<WriterPostResult>;

/*
 * One request to the writer: its body as it is before gzip, and its type -
 * NDJSON or the JSON envelope. createTelemetryWriterTransport's `send`, for
 * tests to see the bytes a worker posts.
 */
export interface WriterSendArgs {
  url: string;
  tableName: string;
  contentType: string;
  body: Buffer;
  timeoutMs: number;
}

export type WriterSendFn = (args: WriterSendArgs) => Promise<WriterPostResult>;

const defaultSend: WriterSendFn = async (
  args: WriterSendArgs,
): Promise<WriterPostResult> => {
  let response: HTTPResponse<JSONObject> | HTTPErrorResponse;
  try {
    let dataToSend: Buffer = args.body;
    let isCompressed: boolean = false;
    if (
      isTelemetryWriterCompressionEnabled() &&
      args.body.byteLength >= TELEMETRY_WRITER_GZIP_THRESHOLD_BYTES
    ) {
      dataToSend = await gzipAsync(args.body);
      isCompressed = true;
    }

    try {
      const counter: ReturnType<
        typeof AppMetrics.getTelemetryWriterForwardBytesCounter
      > = AppMetrics.getTelemetryWriterForwardBytesCounter();
      counter.add(args.body.byteLength, {
        "db.collection.name": args.tableName,
        encoding: "raw",
      });
      if (isCompressed) {
        counter.add(dataToSend.byteLength, {
          "db.collection.name": args.tableName,
          encoding: "gzip",
        });
      }
    } catch {
      // Metrics must never interfere with forwarding.
    }

    response = await API.post<JSONObject>({
      url: URL.fromString(args.url),
      data: dataToSend,
      headers: {
        ...ClusterKeyAuthorization.getClusterKeyHeaders(),
        "Content-Type": args.contentType,
        ...(isCompressed ? { "Content-Encoding": "gzip" } : {}),
      },
      options: {
        timeout: args.timeoutMs,
        skipAuthRefresh: true,
        sameServerRedirectsOnly: true,
      },
    });
  } catch (err) {
    /*
     * API.post throws (APIException) when no HTTP response exists at all —
     * connection refused, reset, DNS, timeout. Outcome unknown; statusCode 0
     * classifies it transient.
     */
    return {
      statusCode: 0,
      errorMessage: err instanceof Error ? err.message : String(err),
    };
  }

  if (response instanceof HTTPErrorResponse) {
    return {
      statusCode: response.statusCode,
      errorMessage: response.message,
    };
  }

  return { statusCode: response.statusCode };
};

/*
 * Writer-tier verdicts that mean "retry with the same token": overload
 * shedding (429) and gateway/unavailability statuses where the request may
 * or may not have been processed.
 */
const TRANSIENT_HTTP_STATUSES: Set<number> = new Set([429, 502, 503, 504]);

function isDefinitiveStatus(statusCode: number): boolean {
  /*
   * Anything outside real HTTP semantics (0, -1, undefined coerced) is a
   * network-level failure with an unknown outcome — transient by the dedup
   * token argument above.
   */
  return statusCode >= 100 && statusCode < 600;
}

/*
 * Strict lower-bound JSON UTF-8 byte estimator used before splitting oversized
 * batches (#11739). Guaranteed never to exceed Buffer.byteLength(JSON.stringify(x), "utf8"):
 * - When the lower bound for a row slice already exceeds maxBodyBytes, we split
 *   immediately via O(1) prefix-sum math without allocating or discarding a
 *   full-batch JSON.stringify buffer.
 * - When the lower bound fits, we serialize the slice once and reuse the
 *   resulting Buffer for HTTP delivery (falling back to a split only if heavy
 *   escaping/UTF-8 expansion pushes exact bytes over maxBodyBytes).
 */
const MAX_MIN_JSON_ESTIMATE_DEPTH: number = 8;
// Exact byte length of '{"tableName":"","rows":[],"dedupToken":""}'.
const ENVELOPE_BASE_BYTES: number = 42;
// Exact byte length of ',"clickhouseSettings":'.
const CLICKHOUSE_SETTINGS_KEY_BYTES: number = 22;

function estimateMinJsonValueBytes(value: unknown, depth: number): number {
  if (value === null) {
    return 4;
  }

  const valueType: string = typeof value;
  if (valueType === "string") {
    return (value as string).length + 2;
  }
  if (valueType === "number") {
    const num: number = value as number;
    if (!Number.isFinite(num)) {
      return 4; // null
    }
    return num < 0 ? 2 : 1;
  }
  if (valueType === "boolean") {
    return (value as boolean) ? 4 : 5;
  }
  if (valueType !== "object") {
    return 4;
  }

  if (value instanceof Date) {
    return isNaN(value.getTime()) ? 4 : 26;
  }

  if (typeof (value as { toJSON?: unknown }).toJSON === "function") {
    return 1;
  }

  if (depth >= MAX_MIN_JSON_ESTIMATE_DEPTH) {
    return 2;
  }

  if (Array.isArray(value)) {
    let total: number = 2; // []
    for (let i: number = 0; i < value.length; i++) {
      if (i > 0) {
        total += 1; // ,
      }
      const item: unknown = value[i];
      if (
        item === undefined ||
        typeof item === "function" ||
        typeof item === "symbol"
      ) {
        total += 4; // null
      } else {
        total += estimateMinJsonValueBytes(item, depth + 1);
      }
    }
    return total;
  }

  let total: number = 2; // {}
  let serializedKeys: number = 0;
  const record: Record<string, unknown> = value as Record<string, unknown>;
  for (const key in record) {
    if (!Object.prototype.hasOwnProperty.call(record, key)) {
      continue;
    }
    const propVal: unknown = record[key];
    if (
      propVal === undefined ||
      typeof propVal === "function" ||
      typeof propVal === "symbol"
    ) {
      continue;
    }
    if (serializedKeys > 0) {
      total += 1; // ,
    }
    // "key":value -> quotes (2) + colon (1) + key.length
    total += key.length + 3 + estimateMinJsonValueBytes(propVal, depth + 1);
    serializedKeys++;
  }
  return total;
}

export function estimateMinRowJsonBytes(row: JSONObject): number {
  return estimateMinJsonValueBytes(row, 0);
}

export function estimateMinEnvelopeBytes(
  tableName: string,
  dedupToken: string,
  clickhouseSettings: ClickHouseSettings | undefined,
): number {
  let bytes: number =
    ENVELOPE_BASE_BYTES + tableName.length + dedupToken.length;
  if (clickhouseSettings !== undefined) {
    bytes +=
      CLICKHOUSE_SETTINGS_KEY_BYTES +
      estimateMinJsonValueBytes(clickhouseSettings, 0);
  }
  return bytes;
}

// A slice of a group - rows `start` to `end` - posted under its own token.
type SlicePoster = (
  start: number,
  end: number,
  sliceToken: string,
  sliceSubmissionRowCounts: Array<number> | undefined,
) => Promise<void>;

export function createTelemetryWriterTransport(
  postFn?: WriterPostFn,
  options?: {
    // The request itself (tests): NDJSON and the JSON envelope alike.
    send?: WriterSendFn | undefined;
    // The clock NDJSON's pause after a refusal is measured by (tests).
    now?: (() => number) | undefined;
  },
): FanInInsertTransport {
  const send: WriterSendFn = options?.send ?? defaultSend;
  const now: () => number = options?.now ?? Date.now;

  // When a writer last refused NDJSON: an older one, mid-upgrade.
  let ndjsonRefusedAtMs: number | null = null;

  const mayPostNdjson: () => boolean = (): boolean => {
    // A post function of the envelope's (tests) is handed the envelope.
    if (postFn || !isTelemetryWriterNdjsonEnabled()) {
      return false;
    }

    return (
      ndjsonRefusedAtMs === null ||
      now() - ndjsonRefusedAtMs >= TELEMETRY_WRITER_NDJSON_RETRY_AFTER_MS
    );
  };

  const postBatch: (
    tableName: string,
    rows: Array<JSONObject>,
    dedupToken: string,
    clickhouseSettings: ClickHouseSettings | undefined,
    baseUrl: string,
    maxBodyBytes: number,
    submissionRowCounts: Array<number> | undefined,
  ) => Promise<void> = async (
    tableName: string,
    rows: Array<JSONObject>,
    dedupToken: string,
    clickhouseSettings: ClickHouseSettings | undefined,
    baseUrl: string,
    maxBodyBytes: number,
    submissionRowCounts: Array<number> | undefined,
  ): Promise<void> => {
    const requestUrl: string = `${baseUrl}${TELEMETRY_WRITER_INSERT_ROUTE}`;
    const timeoutMs: number = getTelemetryWriterRequestTimeoutMs();

    const countSplit: () => void = (): void => {
      try {
        AppMetrics.getTelemetryWriterForwardSplitsCounter().add(1, {
          "db.collection.name": tableName,
        });
      } catch {
        // Ignore metric errors on split path.
      }
    };

    const throwUnlessAccepted: (
      result: WriterPostResult,
      sliceLength: number,
    ) => void = (result: WriterPostResult, sliceLength: number): void => {
      if (result.statusCode >= 200 && result.statusCode < 300) {
        return;
      }

      const detail: string = `telemetry-writer insert into ${tableName} (${sliceLength} rows) returned status ${result.statusCode}${result.errorMessage ? `: ${result.errorMessage}` : ""}`;

      if (
        TRANSIENT_HTTP_STATUSES.has(result.statusCode) ||
        !isDefinitiveStatus(result.statusCode)
      ) {
        throw new TransientInsertError(detail);
      }

      throw new Error(detail);
    };

    /*
     * Byte-aware splitting, the same whichever way the rows are posted: the
     * writer route reads at most 50 MB, and a 413 is (correctly) classified
     * permanent — so an oversized group would be dropped after retries, a
     * failure mode the direct ClickHouse path never had. Halve
     * deterministically instead, under derived tokens ("<token>#0" /
     * "<token>#1") that keep the halves' labels apart. The halves are posted
     * - and so stored - one after the other: if the second fails after the
     * first was stored, a retry of the group stores the first again (no
     * token reaches ClickHouse on an async insert, #11536). So the group is
     * halved between its submissions (getGroupSplit): each job's rows go in
     * one post, stored together or not at all - a Kubernetes cost job's
     * retry skips the windows it finds stored, and would skip one stored
     * only in part (#11545). Halves post sequentially — this all happens
     * under one fan-in insert slot, and splitting must not multiply the
     * pod's concurrent load.
     */

    // The rows posted as the JSON envelope: the slicer, built on first use.
    const createJsonSlicePoster: () => SlicePoster = (): SlicePoster => {
      /*
       * Compute per-row lower-bound prefix sums ONCE up front when a batch
       * has multiple rows so oversized parent slices split in O(1) without
       * ever calling JSON.stringify on discarded full/intermediate batches
       * (#11739).
       */
      let prefixMinBytes: Float64Array | null = null;
      if (rows.length > 1) {
        prefixMinBytes = new Float64Array(rows.length + 1);
        for (let i: number = 0; i < rows.length; i++) {
          prefixMinBytes[i + 1] =
            prefixMinBytes[i]! + estimateMinRowJsonBytes(rows[i]!);
        }
      }

      const postSlice: SlicePoster = async (
        start: number,
        end: number,
        sliceToken: string,
        sliceSubmissionRowCounts: Array<number> | undefined,
      ): Promise<void> => {
        const sliceLength: number = end - start;

        if (sliceLength > 1 && prefixMinBytes) {
          const minRowsBytes: number =
            prefixMinBytes[end]! - prefixMinBytes[start]! + (sliceLength - 1);
          const minBodyBytes: number =
            estimateMinEnvelopeBytes(
              tableName,
              sliceToken,
              clickhouseSettings,
            ) + minRowsBytes;

          if (minBodyBytes > maxBodyBytes) {
            countSplit();
            const split: GroupSplit = getGroupSplit({
              rowCount: sliceLength,
              submissionRowCounts: sliceSubmissionRowCounts,
            });
            await postSlice(
              start,
              start + split.index,
              `${sliceToken}#0`,
              split.firstRowCounts,
            );
            await postSlice(
              start + split.index,
              end,
              `${sliceToken}#1`,
              split.secondRowCounts,
            );
            return;
          }
        }

        const sliceRows: Array<JSONObject> =
          start === 0 && end === rows.length ? rows : rows.slice(start, end);

        const body: JSONObject = {
          tableName: tableName,
          rows: sliceRows,
          dedupToken: sliceToken,
          ...(clickhouseSettings
            ? { clickhouseSettings: clickhouseSettings as JSONObject }
            : {}),
        };

        let serializedBuffer: Buffer | undefined = undefined;
        if (sliceLength > 1) {
          /*
           * Exact verification on slices whose lower bound fits: reuses the
           * serialized Buffer for HTTP delivery so fitting slices stringify
           * exactly once. Only slices pushed over the cap by UTF-8/JSON
           * escaping fall back to an extra split here.
           */
          let bodyBytes: number;
          if (postFn) {
            bodyBytes = Buffer.byteLength(JSON.stringify(body), "utf8");
          } else {
            serializedBuffer = Buffer.from(JSON.stringify(body), "utf8");
            bodyBytes = serializedBuffer.byteLength;
          }

          if (bodyBytes > maxBodyBytes) {
            countSplit();
            serializedBuffer = undefined;
            const split: GroupSplit = getGroupSplit({
              rowCount: sliceLength,
              submissionRowCounts: sliceSubmissionRowCounts,
            });
            await postSlice(
              start,
              start + split.index,
              `${sliceToken}#0`,
              split.firstRowCounts,
            );
            await postSlice(
              start + split.index,
              end,
              `${sliceToken}#1`,
              split.secondRowCounts,
            );
            return;
          }
        }

        /*
         * Reuse the UTF-8 JSON buffer already serialized during byte-cap
         * checking instead of letting axios re-run JSON.stringify() on up to
         * 30 MB of telemetry rows a second time.
         */
        const result: WriterPostResult = postFn
          ? await postFn({
              url: requestUrl,
              body: body,
              timeoutMs: timeoutMs,
            })
          : await send({
              url: requestUrl,
              tableName: tableName,
              contentType: "application/json",
              body:
                serializedBuffer ?? Buffer.from(JSON.stringify(body), "utf8"),
              timeoutMs: timeoutMs,
            });

        throwUnlessAccepted(result, sliceLength);
      };

      return postSlice;
    };

    let jsonSlicePoster: SlicePoster | null = null;

    const postJsonSlice: SlicePoster = (
      start: number,
      end: number,
      sliceToken: string,
      sliceSubmissionRowCounts: Array<number> | undefined,
    ): Promise<void> => {
      if (!jsonSlicePoster) {
        jsonSlicePoster = createJsonSlicePoster();
      }

      return jsonSlicePoster(start, end, sliceToken, sliceSubmissionRowCounts);
    };

    if (rows.length === 0 || !mayPostNdjson()) {
      await postJsonSlice(0, rows.length, dedupToken, submissionRowCounts);
      return;
    }

    /*
     * The rows as NDJSON: written once, as the lines ClickHouse will get, and
     * sliced by bytes where a post must be split - its rows, its submissions
     * whole, as the envelope is split.
     */
    const lines: JsonEachRowLines = JsonEachRowBody.toLines(rows);
    const objectLineEnds: Array<number> | null = JsonEachRowBody.objectLineEnds(
      lines.chunks,
    );

    /*
     * A row JSON.stringify did not write as an object (a toJSON's string, an
     * array): the writer would refuse its line, and the worker take that for
     * an older writer's refusal. The envelope carries it, as ever, for the
     * writer to answer as it always has.
     */
    if (!objectLineEnds || objectLineEnds.length !== rows.length) {
      await postJsonSlice(0, rows.length, dedupToken, submissionRowCounts);
      return;
    }

    const lineEnds: Array<number> = objectLineEnds;

    const postNdjsonSlice: SlicePoster = async (
      start: number,
      end: number,
      sliceToken: string,
      sliceSubmissionRowCounts: Array<number> | undefined,
    ): Promise<void> => {
      /*
       * A writer refused NDJSON since these rows were written as lines - the
       * group's other half, or another group's: the envelope, as for those.
       */
      if (!mayPostNdjson()) {
        await postJsonSlice(start, end, sliceToken, sliceSubmissionRowCounts);
        return;
      }

      const sliceLength: number = end - start;
      const startByte: number = start === 0 ? 0 : lineEnds[start - 1]!;
      const endByte: number = lineEnds[end - 1]!;
      const header: Buffer = encodeWriterNdjsonHeader({
        tableName: tableName,
        dedupToken: sliceToken,
        rowCount: sliceLength,
        clickhouseSettings: clickhouseSettings,
      });

      if (
        sliceLength > 1 &&
        header.byteLength + (endByte - startByte) > maxBodyBytes
      ) {
        countSplit();
        const split: GroupSplit = getGroupSplit({
          rowCount: sliceLength,
          submissionRowCounts: sliceSubmissionRowCounts,
        });
        await postNdjsonSlice(
          start,
          start + split.index,
          `${sliceToken}#0`,
          split.firstRowCounts,
        );
        await postNdjsonSlice(
          start + split.index,
          end,
          `${sliceToken}#1`,
          split.secondRowCounts,
        );
        return;
      }

      const result: WriterPostResult = await send({
        url: requestUrl,
        tableName: tableName,
        contentType: TELEMETRY_WRITER_NDJSON_CONTENT_TYPE,
        body: Buffer.concat([
          header,
          ...JsonEachRowBody.slice(lines.chunks, startByte, endByte),
        ] as Array<Uint8Array>),
        timeoutMs: timeoutMs,
      });

      if (NDJSON_REFUSED_STATUSES.has(result.statusCode)) {
        ndjsonRefusedAtMs = now();
        logger.warn(
          `TelemetryWriterClient: the telemetry writer refused ${sliceLength} rows for ${tableName} posted as NDJSON (status ${result.statusCode}${result.errorMessage ? `: ${result.errorMessage}` : ""}): an older writer, mid-upgrade. Posting them as JSON, and every group for the next ${Math.round(
            TELEMETRY_WRITER_NDJSON_RETRY_AFTER_MS / 60_000,
          )} minutes.`,
          { tableName, rows: sliceLength },
        );
        await postJsonSlice(start, end, sliceToken, sliceSubmissionRowCounts);
        return;
      }

      throwUnlessAccepted(result, sliceLength);
    };

    await postNdjsonSlice(0, rows.length, dedupToken, submissionRowCounts);
  };

  return async (
    target: FanInInsertTarget,
    rows: Array<JSONObject>,
    options: {
      dedupToken: string;
      clickhouseSettings: ClickHouseSettings | undefined;
      submissionRowCounts?: Array<number> | undefined;
    },
  ): Promise<void> => {
    const baseUrl: string | null = getTelemetryWriterUrl();
    if (!baseUrl) {
      /*
       * The transport is only installed when the URL is configured; losing
       * it mid-flight (env mutation in tests) is a permanent config error,
       * not something a same-token retry can fix.
       */
      throw new Error(
        "TelemetryWriterClient: TELEMETRY_WRITER_URL is not configured.",
      );
    }

    await postBatch(
      target.model.tableName,
      rows,
      options.dedupToken,
      options.clickhouseSettings,
      baseUrl,
      getTelemetryWriterMaxBodyBytes(),
      options.submissionRowCounts,
    );

    /*
     * The writer tier stored them, from lines it does not read: their
     * projects are stamped here, for the security pipeline's crons (#12148).
     */
    SecurityDataArrivals.recordRows(target.model.tableName, rows);
  };
}

// Where a group too big to post whole is halved, and each half's submissions.
export interface GroupSplit {
  index: number;
  firstRowCounts: Array<number> | undefined;
  secondRowCounts: Array<number> | undefined;
}

/*
 * At the end of the submission nearest the group's middle, so no
 * submission - no job's rows - is split between two posts. A group of one
 * submission is halved by rows, as every group was before; so is one whose
 * counts do not add up to its rows, which are then not trusted.
 */
export function getGroupSplit(data: {
  rowCount: number;
  submissionRowCounts: Array<number> | undefined;
}): GroupSplit {
  const middle: number = Math.floor(data.rowCount / 2);
  const counts: Array<number> | undefined = data.submissionRowCounts;
  const total: number = (counts || []).reduce(
    (sum: number, count: number): number => {
      return sum + count;
    },
    0,
  );

  if (
    !counts ||
    counts.length < 2 ||
    total !== data.rowCount ||
    counts.some((count: number): boolean => {
      return !Number.isInteger(count) || count < 1;
    })
  ) {
    return {
      index: middle,
      firstRowCounts: undefined,
      secondRowCounts: undefined,
    };
  }

  let boundary: number = 0;
  let bestIndex: number = 0;
  let bestSubmissions: number = 0;

  // The boundaries between submissions: after the first, ..., before the last.
  for (
    let submission: number = 0;
    submission < counts.length - 1;
    submission++
  ) {
    boundary += counts[submission]!;

    if (
      bestIndex === 0 ||
      Math.abs(boundary - data.rowCount / 2) <
        Math.abs(bestIndex - data.rowCount / 2)
    ) {
      bestIndex = boundary;
      bestSubmissions = submission + 1;
    }
  }

  return {
    index: bestIndex,
    firstRowCounts: counts.slice(0, bestSubmissions),
    secondRowCounts: counts.slice(bestSubmissions),
  };
}
