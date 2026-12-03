import { JSONObject } from "../../../Types/JSON";
import JsonEachRowBody, {
  JsonEachRowLines,
} from "../AnalyticsDatabase/JsonEachRowBody";
import {
  InsertLines,
  JSON_COMPACT_EACH_ROW_WITH_NAMES,
  isJsonCompactInsertEnabled,
} from "../AnalyticsDatabase/JsonCompactEachRowBody";
import {
  FanInInsertError,
  FanInInsertTarget,
  FanInSubmitResult,
  isRetryableInsertError,
  readWriterWaitForAsyncInsertFromEnv,
} from "./TelemetryFanInWriter";
import { type ClickHouseSettings } from "@clickhouse/client";

export { readWriterWaitForAsyncInsertFromEnv } from "./TelemetryFanInWriter";

/*
 * Writer-tier request handling for the telemetry fan-in path, kept free of
 * Express so the admission, validation, and status mapping are unit-testable.
 * The App router (App/FeatureSet/Telemetry/API/TelemetryWriter.ts) is a
 * thin shell: cluster-key auth → pre-parse inflight + byte gate → JSON parse →
 * handleWriterInsert; or, for an NDJSON body (#12220), the body's bytes →
 * parseWriterNdjsonInsertRequest → handleParsedWriterInsert.
 *
 * Status contract (mirrored by TelemetryWriterClient's classification):
 * - 200: ClickHouse accepted the rows — durably flushed by default, or
 *   into its async-insert buffer (ClickHouse owns flushing) when
 *   TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT=false, or
 *   TELEMETRY_WAIT_FOR_ASYNC_INSERT=false on the writer pods.
 * - 400: malformed request — never retried; but a worker whose NDJSON is
 *   refused posts the same rows again as the JSON envelope, as an older
 *   writer that reads no NDJSON refuses it with 400 (#12220). A worker
 *   whose rows with their columns named once are refused posts them again
 *   as JSONEachRow lines, as a writer older than those refuses them with
 *   400 (#12225).
 * - 429: this pod is at its inflight request or byte cap — retry (load
 *   shedding runs BEFORE body reading/JSON parsing so saturated writer pods
 *   reject in O(1) without allocating up to 50 MB per rejected request).
 * - 500: insert failed definitively after the local writer's retries.
 * - 503: retry — a still-transient insert failure after the local writer
 *   exhausted its retries, a misconfigured (forwarding) pod, or an unknown
 *   table. Unknown tables are 503 rather than 400 because of rolling
 *   upgrades: a new-image worker can submit rows for a just-added
 *   analytics table to an old-image writer that does not know it yet;
 *   retries outlive the skew window and the rows land once the writer
 *   rolls, whereas a 400 would permanently drop them.
 */

export const DEFAULT_WRITER_MAX_INFLIGHT_REQUESTS: number = 100;
export const DEFAULT_WRITER_MAX_INFLIGHT_BYTES: number = 256 * 1024 * 1024;
export const DEFAULT_UNKNOWN_CONTENT_LENGTH_BYTES: number = 1 * 1024 * 1024;
export const GZIP_INFLIGHT_EXPANSION_FACTOR: number = 6;

export interface TelemetryWriterInsertRequest {
  tableName: string;
  rows: Array<JSONObject>;
  dedupToken: string;
  clickhouseSettings: ClickHouseSettings | undefined;
}

/*
 * PASSED THROUGH, NOT PARSED (#12220).
 *
 * A worker's rows posted as NDJSON (Content-Type application/x-ndjson,
 * TelemetryWriterClient): a first line of JSON naming the table, the token,
 * the rows' count and the ClickHouse settings, then the rows as the
 * JSONEachRow lines the worker would have sent ClickHouse itself
 * (JsonEachRowBody.encode). The writer reads that first line and the
 * framing of the rest - a search for line feeds - and hands the rest on as
 * it came, to be inserted as it came. The JSON envelope cost the writer
 * JSON.parse of up to 30 MB a request into objects three to six times its
 * size, held until the insert, then JSON.stringify of every row again; and
 * the bytes ClickHouse got were the same.
 *
 * WITH THE COLUMNS NAMED ONCE (#12225). When the first line also says
 * `"format":"JSONCompactEachRowWithNames"`, the next line names the
 * columns and each row after it is a JSON array of its values in that
 * order (JsonCompactEachRowLines). The rows' count does not count the
 * names line. The writer reads the names line too, and inserts the rows
 * under it. A writer older than this reads the names line as a row that is
 * no JSON object and answers 400, and the worker posts the rows again as
 * JSONEachRow lines.
 */
export interface TelemetryWriterLinesInsertRequest {
  tableName: string;
  lines: InsertLines;
  dedupToken: string;
  clickhouseSettings: ClickHouseSettings | undefined;
}

/*
 * The most an NDJSON insert's first line may be (a table, a token,
 * settings), and the most its names line may be.
 */
export const MAX_WRITER_NDJSON_HEADER_BYTES: number = 64 * 1024;

// The formats an NDJSON insert's first line may name (#12225).
export const WRITER_NDJSON_FORMATS: ReadonlyArray<string> = [
  "JSONEachRow",
  JSON_COMPACT_EACH_ROW_WITH_NAMES,
];

// A names line, parsed: column names, each a non-empty string, none twice.
function isColumnNames(value: unknown): value is Array<string> {
  if (!Array.isArray(value) || value.length === 0) {
    return false;
  }

  const seen: Set<string> = new Set();

  for (const name of value) {
    if (typeof name !== "string" || name === "" || seen.has(name)) {
      return false;
    }

    seen.add(name);
  }

  return true;
}

export interface WriterInsertOutcome {
  statusCode: number;
  body: JSONObject;
}

/*
 * Counting + byte-budget gate for concurrently-served insert requests.
 * Checked BEFORE body reading/JSON parsing so overloaded writer pods reject
 * with 429 in O(1) without buffering or parsing tens of megabytes of JSON.
 *
 * When `maxBytes` is configured, one request may cross `maxBytes` on its own
 * when `currentBytes === 0` (preventing livelock on a single large batch),
 * while any concurrent request that would push `currentBytes` above `maxBytes`
 * (or arrives while already at/above `maxBytes`) is shed with 429.
 */
export class InflightGate {
  private max: number;
  private maxBytes: number | undefined;
  private current: number = 0;
  private currentBytes: number = 0;

  public constructor(max: number, maxBytes?: number | undefined) {
    this.max = max;
    this.maxBytes =
      typeof maxBytes === "number" && Number.isFinite(maxBytes) && maxBytes > 0
        ? Math.floor(maxBytes)
        : undefined;
  }

  public tryAcquire(estimatedBytes: number = 0): boolean {
    if (this.current >= this.max) {
      return false;
    }

    const bytes: number =
      Number.isFinite(estimatedBytes) && estimatedBytes > 0
        ? Math.floor(estimatedBytes)
        : 0;

    if (
      this.maxBytes !== undefined &&
      (this.currentBytes >= this.maxBytes ||
        (this.currentBytes > 0 && this.currentBytes + bytes > this.maxBytes))
    ) {
      return false;
    }

    this.current++;
    this.currentBytes += bytes;
    return true;
  }

  public release(estimatedBytes: number = 0): void {
    const bytes: number =
      Number.isFinite(estimatedBytes) && estimatedBytes > 0
        ? Math.floor(estimatedBytes)
        : 0;
    this.current = Math.max(0, this.current - 1);
    this.currentBytes = Math.max(0, this.currentBytes - bytes);
  }

  public get inflight(): number {
    return this.current;
  }

  public get inflightBytes(): number {
    return this.currentBytes;
  }
}

export function readWriterMaxInflightRequestsFromEnv(): number {
  const raw: string | undefined =
    process.env["TELEMETRY_WRITER_MAX_INFLIGHT_REQUESTS"];
  const parsed: number = parseInt(raw || "", 10);
  return !isNaN(parsed) && parsed > 0
    ? parsed
    : DEFAULT_WRITER_MAX_INFLIGHT_REQUESTS;
}

export function readWriterMaxInflightBytesFromEnv(): number {
  const raw: string | undefined =
    process.env["TELEMETRY_WRITER_MAX_INFLIGHT_BYTES"];
  const parsed: number = parseInt(raw || "", 10);
  return !isNaN(parsed) && parsed > 0
    ? parsed
    : DEFAULT_WRITER_MAX_INFLIGHT_BYTES;
}

/*
 * Pre-parse byte estimate for an incoming writer POST derived purely from
 * request headers (Content-Length + Content-Encoding) so admission never has
 * to touch the body stream. Compressed payloads are scaled up by
 * GZIP_INFLIGHT_EXPANSION_FACTOR and every estimate is bounded by
 * `maxSingleRequestBytes` (the route's body limit).
 */
export function estimateWriterRequestBytes(
  headers: Record<string, string | Array<string> | undefined>,
  maxSingleRequestBytes: number,
): number {
  const cap: number =
    Number.isFinite(maxSingleRequestBytes) && maxSingleRequestBytes > 0
      ? Math.floor(maxSingleRequestBytes)
      : DEFAULT_WRITER_MAX_INFLIGHT_BYTES;

  const rawLength: string | Array<string> | undefined =
    headers["content-length"];
  const lengthStr: string | undefined = Array.isArray(rawLength)
    ? rawLength[0]
    : rawLength;

  let wireBytes: number;
  if (lengthStr !== undefined && lengthStr.trim() !== "") {
    const parsed: number = Number(lengthStr.trim());
    if (Number.isFinite(parsed) && parsed >= 0) {
      wireBytes = Math.floor(parsed);
    } else {
      wireBytes = Math.min(DEFAULT_UNKNOWN_CONTENT_LENGTH_BYTES, cap);
    }
  } else {
    wireBytes = Math.min(DEFAULT_UNKNOWN_CONTENT_LENGTH_BYTES, cap);
  }

  const rawEncoding: string | Array<string> | undefined =
    headers["content-encoding"];
  const encoding: string = (
    Array.isArray(rawEncoding) ? rawEncoding.join(",") : rawEncoding || ""
  ).toLowerCase();

  const isCompressed: boolean =
    encoding.includes("gzip") ||
    encoding.includes("deflate") ||
    encoding.includes("br") ||
    encoding.includes("zstd");

  const estimated: number = isCompressed
    ? wireBytes * GZIP_INFLIGHT_EXPANSION_FACTOR
    : wireBytes;

  return Math.min(estimated, cap);
}

export type TableTargetResolver = (
  tableName: string,
) => FanInInsertTarget | undefined;

/*
 * Build a tableName → insert-target resolver from the analytics-service
 * singletons (Common/Server/Services/Index.ts exports AnalyticsServices).
 * The map is built lazily on first call so import order at boot does not
 * matter.
 */
export function createTableTargetResolver(
  targets: Array<FanInInsertTarget>,
): TableTargetResolver {
  let byTable: Map<string, FanInInsertTarget> | null = null;

  return (tableName: string): FanInInsertTarget | undefined => {
    if (!byTable) {
      byTable = new Map<string, FanInInsertTarget>();
      for (const target of targets) {
        byTable.set(target.model.tableName, target);
      }
    }
    return byTable.get(tableName);
  };
}

export function parseWriterInsertRequest(
  body: unknown,
): TelemetryWriterInsertRequest | { error: string } {
  if (!body || typeof body !== "object" || Array.isArray(body)) {
    return { error: "Request body must be a JSON object." };
  }

  const json: JSONObject = body as JSONObject;

  const tableName: unknown = json["tableName"];
  if (typeof tableName !== "string" || tableName.trim() === "") {
    return { error: "tableName must be a non-empty string." };
  }

  const rows: unknown = json["rows"];
  if (!Array.isArray(rows)) {
    return { error: "rows must be an array." };
  }
  for (const row of rows) {
    if (!row || typeof row !== "object" || Array.isArray(row)) {
      return { error: "rows must contain only JSON objects." };
    }
  }

  /*
   * The worker-side writer sends a token on EVERY payload: the one it
   * minted for its group (or the halves it split an oversized group into).
   * It labels the group, which this pod inserts on its own under it; no
   * async insert hands it to ClickHouse (#11536), so a retry of a payload
   * that landed may land again.
   */
  const dedupToken: unknown = json["dedupToken"];
  if (typeof dedupToken !== "string" || dedupToken.trim() === "") {
    return { error: "dedupToken must be a non-empty string." };
  }

  const clickhouseSettings: unknown = json["clickhouseSettings"];
  if (
    clickhouseSettings !== undefined &&
    (typeof clickhouseSettings !== "object" ||
      clickhouseSettings === null ||
      Array.isArray(clickhouseSettings))
  ) {
    return { error: "clickhouseSettings must be an object when present." };
  }

  return {
    tableName: tableName,
    rows: rows as Array<JSONObject>,
    dedupToken: dedupToken,
    clickhouseSettings: clickhouseSettings as ClickHouseSettings | undefined,
  };
}

/*
 * An NDJSON insert's bytes (TelemetryWriterLinesInsertRequest), or why they
 * are refused (400): its first line must be a JSON object naming the table,
 * the token and the rows' count, as the envelope does, and the rest must be
 * that many JSONEachRow lines, the last ending in a line feed too
 * (JsonEachRowBody.readLines). Checked before the rows join a batch: a
 * request ClickHouse could not read would have it refuse every other
 * worker's rows merged with it. JSON.parse reads the first line alone.
 *
 * Rows with their columns named once (#12225) need a names line after the
 * first line: a JSON array of distinct, non-empty column names, which
 * JSON.parse reads too. That many rows follow, each a JSON array on its
 * own line. A writer with CLICKHOUSE_INSERT_JSON_COMPACT=false refuses them
 * (400), and the worker posts them as JSONEachRow lines.
 */
export function parseWriterNdjsonInsertRequest(
  bytes: Uint8Array,
  options?: {
    // Whether rows with their columns named once are taken (tests).
    acceptsCompact?: boolean | undefined;
  },
): TelemetryWriterLinesInsertRequest | { error: string } {
  const body: Buffer = Buffer.isBuffer(bytes)
    ? bytes
    : Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const headerEnd: number = body.indexOf(0x0a);

  if (headerEnd === -1 || headerEnd > MAX_WRITER_NDJSON_HEADER_BYTES) {
    return {
      error:
        "An NDJSON insert opens with a line of JSON naming its tableName, dedupToken and rowCount.",
    };
  }

  let header: unknown;

  try {
    header = JSON.parse(body.toString("utf8", 0, headerEnd));
  } catch {
    header = null;
  }

  if (!header || typeof header !== "object" || Array.isArray(header)) {
    return {
      error: "The first line of an NDJSON insert must be a JSON object.",
    };
  }

  const json: JSONObject = header as JSONObject;

  const tableName: unknown = json["tableName"];
  if (typeof tableName !== "string" || tableName.trim() === "") {
    return { error: "tableName must be a non-empty string." };
  }

  const dedupToken: unknown = json["dedupToken"];
  if (typeof dedupToken !== "string" || dedupToken.trim() === "") {
    return { error: "dedupToken must be a non-empty string." };
  }

  const rowCount: unknown = json["rowCount"];
  if (
    typeof rowCount !== "number" ||
    !Number.isSafeInteger(rowCount) ||
    rowCount < 0
  ) {
    return { error: "rowCount must be the number of rows that follow." };
  }

  const clickhouseSettings: unknown = json["clickhouseSettings"];
  if (
    clickhouseSettings !== undefined &&
    (typeof clickhouseSettings !== "object" ||
      clickhouseSettings === null ||
      Array.isArray(clickhouseSettings))
  ) {
    return { error: "clickhouseSettings must be an object when present." };
  }

  const format: unknown = json["format"];
  if (
    format !== undefined &&
    (typeof format !== "string" || !WRITER_NDJSON_FORMATS.includes(format))
  ) {
    return {
      error: `format must be one of ${WRITER_NDJSON_FORMATS.join(", ")} when present.`,
    };
  }

  const rest: Buffer = body.subarray(headerEnd + 1);

  if (format !== JSON_COMPACT_EACH_ROW_WITH_NAMES) {
    const lines: JsonEachRowLines | { error: string } =
      JsonEachRowBody.readLines(rest, rowCount);

    if ("error" in lines) {
      return { error: lines.error };
    }

    return {
      tableName: tableName,
      lines: lines,
      dedupToken: dedupToken,
      clickhouseSettings: clickhouseSettings as ClickHouseSettings | undefined,
    };
  }

  if (!(options?.acceptsCompact ?? isJsonCompactInsertEnabled())) {
    return {
      error: `This writer takes no rows in ${JSON_COMPACT_EACH_ROW_WITH_NAMES} (CLICKHOUSE_INSERT_JSON_COMPACT is false): post them as JSONEachRow lines.`,
    };
  }

  const namesEnd: number = rest.indexOf(0x0a);

  if (namesEnd === -1 || namesEnd > MAX_WRITER_NDJSON_HEADER_BYTES) {
    return {
      error: `Rows in ${JSON_COMPACT_EACH_ROW_WITH_NAMES} follow a line naming their columns.`,
    };
  }

  let names: unknown;

  try {
    names = JSON.parse(rest.toString("utf8", 0, namesEnd));
  } catch {
    names = null;
  }

  if (!isColumnNames(names)) {
    return {
      error:
        "The line naming the columns must be a JSON array of distinct, non-empty strings.",
    };
  }

  const rows: JsonEachRowLines | { error: string } = JsonEachRowBody.readLines(
    rest.subarray(namesEnd + 1),
    rowCount,
    "array",
  );

  if ("error" in rows) {
    return { error: rows.error };
  }

  return {
    tableName: tableName,
    lines: {
      names: rest.subarray(0, namesEnd + 1),
      chunks: rows.chunks,
      rowCount: rows.rowCount,
      byteLength: rows.byteLength,
    },
    dedupToken: dedupToken,
    clickhouseSettings: clickhouseSettings as ClickHouseSettings | undefined,
  };
}

// How the writer hands a request's rows to its fan-in writer.
export interface WriterSubmitOptions {
  dedupToken: string;
  clickhouseSettings?: ClickHouseSettings | undefined;
  coalesce?: boolean | undefined;
  due?: boolean | undefined;
}

export interface WriterInsertDeps {
  resolveTarget: TableTargetResolver;
  submit: (
    target: FanInInsertTarget,
    rows: Array<JSONObject>,
    options: WriterSubmitOptions,
  ) => Promise<FanInSubmitResult>;
  /*
   * An NDJSON insert's rows, as they came (TelemetryFanInWriter.submitLines):
   * JSONEachRow lines, or compact lines under their names line (#12225).
   */
  submitLines: (
    target: FanInInsertTarget,
    lines: InsertLines,
    options: WriterSubmitOptions,
  ) => Promise<FanInSubmitResult>;
  /*
   * True when THIS pod is itself configured to forward inserts to a remote
   * writer (TELEMETRY_WRITER_URL set). Serving inserts in that state would
   * bounce payloads between pods indefinitely, so refuse loudly instead.
   */
  forwardingEnabled: boolean;
  /*
   * Optional override for TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT (injectable
   * in tests). When undefined, reads TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT
   * from the environment.
   */
  waitForAsyncInsert?: boolean | undefined;
}

const FORWARDING_POD_OUTCOME: WriterInsertOutcome = {
  statusCode: 503,
  body: {
    message:
      "This pod forwards telemetry inserts to a remote writer (TELEMETRY_WRITER_URL is set); it cannot serve writer inserts. Point workers at the telemetry-writer deployment instead.",
  },
};

// A JSON envelope's insert: its body, parsed (parseWriterInsertRequest).
export async function handleWriterInsert(
  body: unknown,
  deps: WriterInsertDeps,
): Promise<WriterInsertOutcome> {
  if (deps.forwardingEnabled) {
    return FORWARDING_POD_OUTCOME;
  }

  return handleParsedWriterInsert(parseWriterInsertRequest(body), deps);
}

/*
 * An insert read either way - the envelope's rows (parseWriterInsertRequest)
 * or an NDJSON insert's lines (parseWriterNdjsonInsertRequest) - or why it
 * was refused.
 */
export async function handleParsedWriterInsert(
  parsed:
    | TelemetryWriterInsertRequest
    | TelemetryWriterLinesInsertRequest
    | { error: string },
  deps: WriterInsertDeps,
): Promise<WriterInsertOutcome> {
  if (deps.forwardingEnabled) {
    return FORWARDING_POD_OUTCOME;
  }

  if ("error" in parsed) {
    return { statusCode: 400, body: { message: parsed.error } };
  }

  const rowCount: number =
    "lines" in parsed ? parsed.lines.rowCount : parsed.rows.length;

  if (rowCount === 0) {
    return { statusCode: 200, body: { rowsAccepted: 0 } };
  }

  const target: FanInInsertTarget | undefined = deps.resolveTarget(
    parsed.tableName,
  );
  if (!target) {
    // 503, not 400: see the status contract — version-skew self-healing.
    return {
      statusCode: 503,
      body: {
        message: `Unknown analytics table: ${parsed.tableName}. If this writer pod is mid-rolling-upgrade, retries will succeed once it runs the newer image.`,
      },
    };
  }

  /*
   * Coalesce across workers (#11739, #11726): do NOT pass `due: true`, and
   * mark async submissions `coalesce: true` so TableBuffer merges concurrent
   * worker POSTs for the same table and compatible ClickHouse settings up to
   * maxBatchRows / maxBatchBytes / maxWaitMs into a single large ClickHouse
   * block. Explicit synchronous inserts (`async_insert: 0`) keep their own
   * dedup token intact without merging.
   */
  const asksForSyncInsert: boolean =
    parsed.clickhouseSettings !== undefined &&
    String(parsed.clickhouseSettings.async_insert) === "0";

  const writerWaitForAsyncInsert: boolean | undefined =
    deps.waitForAsyncInsert !== undefined
      ? deps.waitForAsyncInsert
      : readWriterWaitForAsyncInsertFromEnv();

  let effectiveSettings: ClickHouseSettings | undefined =
    parsed.clickhouseSettings;
  if (
    !asksForSyncInsert &&
    writerWaitForAsyncInsert !== undefined &&
    parsed.clickhouseSettings?.wait_for_async_insert === undefined
  ) {
    effectiveSettings = {
      ...(parsed.clickhouseSettings || {}),
      wait_for_async_insert: writerWaitForAsyncInsert ? 1 : 0,
    };
  }

  const submitOptions: WriterSubmitOptions = {
    dedupToken: parsed.dedupToken,
    clickhouseSettings: effectiveSettings,
    coalesce: !asksForSyncInsert,
  };

  try {
    const submission: FanInSubmitResult =
      "lines" in parsed
        ? await deps.submitLines(target, parsed.lines, submitOptions)
        : await deps.submit(target, parsed.rows, submitOptions);
    await submission.flushed;
  } catch (err) {
    const message: string = err instanceof Error ? err.message : String(err);
    const stillTransient: boolean =
      err instanceof FanInInsertError
        ? isRetryableInsertError(err.causeError)
        : isRetryableInsertError(err);
    return {
      statusCode: stillTransient ? 503 : 500,
      body: { message: message },
    };
  }

  return { statusCode: 200, body: { rowsAccepted: rowCount } };
}
