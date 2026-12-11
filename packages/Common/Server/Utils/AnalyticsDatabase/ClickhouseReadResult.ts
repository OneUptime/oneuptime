import { ClickHouseError, ClickHouseSettings } from "@clickhouse/client";
import zlib from "zlib";
import QueryTimeoutException from "../../../Types/Exception/QueryTimeoutException";
import QueryTooLargeException, {
  QueryReadLimit,
} from "../../../Types/Exception/QueryTooLargeException";
import ServerException from "../../../Types/Exception/ServerException";
import ServiceUnavailableException from "../../../Types/Exception/ServiceUnavailableException";
import { JSONObject } from "../../../Types/JSON";
import { NO_BREAK_SPACE } from "../../../Types/NoBreakSpaces";
import { EventLoopBudget } from "../EventLoop";
import logger from "../Logger";
import Telemetry from "../Telemetry";
import AppMetrics from "../Telemetry/AppMetrics";
import { DatabaseSystemName } from "../Telemetry/DatabaseClientSpan";

/*
 * READING A CLICKHOUSE ANSWER (issue #4707).
 *
 * Every analytics read asks ClickHouse for FORMAT JSON: one document that is
 * only whole once the query has finished. A read can end early in more ways
 * than the client library knows about, and each used to reach the API as a
 * SyntaxError from JSON.parse — a 500 "Server Error" the reader could not
 * tell from a crash, recorded on the span as a code fault:
 *
 *   - timeout_overflow_mode 'break' (measured on ClickHouse 24.8 and 26.7):
 *     a grouped or sorted read stopped at its max_execution_time answers
 *     200 with an EMPTY body, and a read that was streaming rows answers 200
 *     with the document cut off mid-row. Never the partial result the mode
 *     is documented to give.
 *   - 'throw' once rows have been streamed: 26.x ends the body with an
 *     `__exception__` block and drops the connection; 24.x finishes the
 *     document with the rows it had and an `"exception"` member, which
 *     parses — partial rows that look complete.
 *   - 'throw' before any row: an HTTP error (408, code 159), which the
 *     client throws as a ClickHouseError.
 *
 * This module turns all of them into what happened: a read stopped at its
 * time limit is a QueryTimeoutException (504, "took longer than 45 seconds
 * ... try a shorter time range or more specific filters"); any other error
 * ClickHouse reports, before or after the rows, is a ClickHouseError with its
 * code and type, exactly as if it had come before the rows. A document is
 * only ever handed back when it is whole and carries no error.
 *
 * AnalyticsDatabaseService.executeQuery runs every read through it, and asks
 * ClickHouse to hold a time-limited read's answer until the query is done
 * (http_wait_end_of_query), so on 26.x a stop always arrives as an error and
 * never as rows followed by a dropped connection.
 */

/*
 * TIMEOUT_EXCEEDED (159): max_execution_time passed under
 * timeout_overflow_mode 'throw'. TOO_SLOW (160): the server estimated up
 * front that the read would not finish in time.
 */
const TIME_LIMIT_ERROR_CODES: ReadonlyArray<string> = ["159", "160"];
const TIME_LIMIT_ERROR_TYPES: ReadonlyArray<string> = [
  "TIMEOUT_EXCEEDED",
  "TOO_SLOW",
];

/*
 * A ClickHouse that does not answer at all (#12798): stopped, restarting or
 * gone from the network, so the read never reached it, or it dropped the
 * connection before it answered. The read is answered 503 with Retry-After
 * (Response.setRetryAfterOf), which probes, OpenTelemetry collectors and any
 * other client that reads Retry-After try again after, in words that name no
 * datastore: a project member reads them, and the server's admin is told
 * which one on OneUptime Health. They were a 500 "Server Error", which
 * nothing tries again.
 */
const CLICKHOUSE_AWAY_ERROR_CODES: ReadonlyArray<string> = [
  "ECONNREFUSED",
  "ECONNRESET",
  "EHOSTUNREACH",
  "ENETUNREACH",
  "ENOTFOUND",
  "EAI_AGAIN",
];

// As often as the App tries ClickHouse again (ClickhouseReconnect).
export const CLICKHOUSE_AWAY_RETRY_AFTER_SECONDS: number = 10;

export const CLICKHOUSE_AWAY_MESSAGE: string =
  "Telemetry storage is not answering right now. Try again in a few seconds.";

/*
 * A read refused for its size (issue #12263). TOO_MANY_ROWS (158) and
 * TOO_MANY_BYTES (307): over its max_rows_to_read or max_bytes_to_read, under
 * read_overflow_mode 'throw'. TOO_MANY_ROWS_OR_BYTES (396): an answer over its
 * max_result_rows or max_result_bytes, under result_overflow_mode 'throw'.
 */
const READ_LIMIT_OF_ERROR_CODE: ReadonlyMap<string, QueryReadLimit> = new Map<
  string,
  QueryReadLimit
>([
  ["158", QueryReadLimit.Rows],
  ["307", QueryReadLimit.Bytes],
  ["396", QueryReadLimit.Result],
]);
const READ_LIMIT_OF_ERROR_TYPE: ReadonlyMap<string, QueryReadLimit> = new Map<
  string,
  QueryReadLimit
>([
  ["TOO_MANY_ROWS", QueryReadLimit.Rows],
  ["TOO_MANY_BYTES", QueryReadLimit.Bytes],
  ["TOO_MANY_ROWS_OR_BYTES", QueryReadLimit.Result],
]);

// What a refused read is told to change.
const NARROW_THE_READ: string =
  "Try a shorter time range or more specific filters.";

// How ClickHouse 25.x and later frame an error written after the rows.
const EXCEPTION_MARKER: string = "__exception__";

const MAX_EXECUTION_TIME_SETTING: string = "max_execution_time";
const MAX_ROWS_TO_READ_SETTING: string = "max_rows_to_read";
const MAX_BYTES_TO_READ_SETTING: string = "max_bytes_to_read";

const BYTES_IN_A_KIBIBYTE: number = 1024;

// An all-caps error type such as TIMEOUT_EXCEEDED, whole and nothing else.
const ERROR_TYPE_PATTERN: RegExp = /^[A-Z][A-Z0-9_]{2,}$/;

/*
 * READING AN ANSWER ROW BY ROW, AS IT ARRIVES (issue #10316).
 *
 * FORMAT JSON is one document, so a read of it is held in full three times
 * over - its text, the document parsed from it in one JSON.parse, and the
 * rows built from that - and the parse holds the event loop for as long as
 * the document takes: 50 to 75 ms for each 10 MB read of a grouped Metrics
 * monitor over 16,000 series (#10108). A read that asks for ROWS_FORMAT is
 * read line by line as its bytes come in (readRows): each row is parsed and
 * handed on, and the event loop is handed back between rows once the read
 * has used its budget, so no read holds it for longer than that and a row,
 * and no read is ever held in memory as text.
 *
 * JSONCompactEachRowWithNames: a line of column names, then a line per row
 * with its values in the same order and the same JSON FORMAT JSON writes
 * them with, measured on ClickHouse 24.8 and 26.7. The names line is written
 * even when there are no rows, so an empty body is still an answer that
 * never started, as it is for FORMAT JSON - a row format without it would
 * read the same as an answer with no rows.
 *
 * What ends such an answer early, measured on both:
 *
 *   - 26.x writes an error that came after the rows as the `__exception__`
 *     block (see readTrailingError), then drops the connection: the body
 *     ends in a socket error after the whole block has arrived.
 *   - 24.x writes it as a last row of one value, the error's text
 *     (`["Code: 159. DB::Exception: ... (TIMEOUT_EXCEEDED) ..."]`), and ends
 *     the body cleanly - even under http_wait_end_of_query, where 26.x
 *     answers with an HTTP error before any row.
 *   - A body cut off mid-row ends without the row's newline.
 *
 * Each becomes what readJson makes of the same answer: a stop at the time
 * limit is a QueryTimeoutException, any other error ClickHouse reports is a
 * ClickHouseError with its code and type, and an answer that ended before
 * it was complete is reported as one - its rows are never passed off as
 * the whole answer.
 */
export const ROWS_FORMAT: string = "JSONCompactEachRowWithNames";

const NEWLINE_BYTE: number = 0x0a;

/*
 * How much of a response's tail to keep after the raw stream fails while a
 * gzipped body is still flushing out its buffered chunks: ClickHouse's
 * __exception__ block sits at the very end and is at most a few KiB.
 */
const MAX_TRAILING_ERROR_BYTES: number = 256 * BYTES_IN_A_KIBIBYTE;

export interface ClickhouseRowsReadOptions extends ClickhouseReadOptions {
  // The X-ClickHouse-Exception-Tag header, which frames a 26.x error block.
  exceptionTag?: string | undefined;
  /*
   * The response's Content-Encoding header when the caller asked the client
   * not to decompress the stream itself (decompress_response_stream: false).
   * Only "gzip" is decompressed here; omitted or "identity" reads `body` as
   * it is.
   */
  contentEncoding?: string | undefined;
  /*
   * The budget the read hands the event loop back by: the caller's, so a
   * read and the work around it keep one clock. A new one when left out.
   */
  budget?: EventLoopBudget | undefined;
}

export interface ClickhouseRowsRead {
  // The answer's columns, in the order ClickHouse wrote them.
  columns: Array<string>;
  // How many rows were handed on.
  rowCount: number;
}

// Where a readRows has got to.
interface RowsReadState {
  // The names line, once it has come.
  columns: Array<string> | null;
  rowCount: number;
  // A 26.x error block, as its text from its opening marker on.
  errorBlock: string | null;
  // The bytes of a line whose newline has not come yet.
  partial: Array<Buffer>;
}

export interface ClickhouseErrorDetails {
  code: string;
  type: string;
  message: string;
}

export interface ClickhouseReadOptions {
  /*
   * The read's max_execution_time, in seconds, when it has one. Named in the
   * message a stopped read is reported with, and what lets an answer that
   * ended early be read as "stopped at the limit".
   */
  timeLimitInSeconds?: number | undefined;
  /*
   * The read's max_rows_to_read and max_bytes_to_read, when it has them:
   * named in the message a read refused for its size is reported with.
   */
  readLimits?: ClickhouseReadLimits | undefined;
}

export interface ClickhouseReadLimits {
  maxRowsToRead?: number | undefined;
  maxBytesToRead?: number | undefined;
}

type ResponseHeaderValues = Record<string, string | Array<string> | undefined>;

interface JsonReadableResultSet {
  json: () => Promise<unknown>;
  text?: (() => Promise<string>) | undefined;
  response_headers?: ResponseHeaderValues | undefined;
}

export default class ClickhouseReadResult {
  /*
   * Whether a failed read is ClickHouse refusing to finish in the time it was
   * given — the raw ClickHouseError, or the QueryTimeoutException this module
   * turned it into.
   */
  public static isTimeLimitError(error: unknown): boolean {
    if (error instanceof QueryTimeoutException) {
      return true;
    }

    if (!error || typeof error !== "object") {
      return false;
    }

    const code: unknown = (error as { code?: unknown }).code;
    const type: unknown = (error as { type?: unknown }).type;

    return (
      (typeof code === "string" && TIME_LIMIT_ERROR_CODES.includes(code)) ||
      (typeof type === "string" && TIME_LIMIT_ERROR_TYPES.includes(type))
    );
  }

  /*
   * The time limit a statement runs under, in seconds: the last
   * `max_execution_time = N` in its text (the SETTINGS clause getQuerySettings
   * appends, which wins over anything sent beside the query), else the one in
   * the per-call settings. Undefined when it has none.
   */
  public static getTimeLimitInSeconds(
    query: string,
    clickhouseSettings?: ClickHouseSettings | undefined,
  ): number | undefined {
    return ClickhouseReadResult.readSetting(
      query,
      MAX_EXECUTION_TIME_SETTING,
      clickhouseSettings?.max_execution_time,
    );
  }

  /*
   * The rows and bytes a statement may read: the last `max_rows_to_read = N`
   * and `max_bytes_to_read = N` in its text, else the per-call settings'
   * (the operator's CLICKHOUSE_READ_MAX_* floor). Each is left out when the
   * read has none.
   */
  public static getReadLimits(
    query: string,
    clickhouseSettings?: ClickHouseSettings | undefined,
  ): ClickhouseReadLimits {
    const maxRowsToRead: number | undefined = ClickhouseReadResult.readSetting(
      query,
      MAX_ROWS_TO_READ_SETTING,
      clickhouseSettings?.max_rows_to_read,
    );
    const maxBytesToRead: number | undefined = ClickhouseReadResult.readSetting(
      query,
      MAX_BYTES_TO_READ_SETTING,
      clickhouseSettings?.max_bytes_to_read,
    );

    return {
      ...(maxRowsToRead !== undefined ? { maxRowsToRead } : {}),
      ...(maxBytesToRead !== undefined ? { maxBytesToRead } : {}),
    };
  }

  /*
   * Which of its bounds a failed read ran into when ClickHouse refused it
   * for its size - the raw ClickHouseError, or the QueryTooLargeException
   * this module turned it into. Null for any other failure.
   */
  public static getReadLimit(error: unknown): QueryReadLimit | null {
    if (error instanceof QueryTooLargeException) {
      return error.limit;
    }

    if (!error || typeof error !== "object") {
      return null;
    }

    const code: unknown = (error as { code?: unknown }).code;
    const type: unknown = (error as { type?: unknown }).type;

    return (
      (typeof code === "string"
        ? READ_LIMIT_OF_ERROR_CODE.get(code)
        : undefined) ||
      (typeof type === "string"
        ? READ_LIMIT_OF_ERROR_TYPE.get(type)
        : undefined) ||
      null
    );
  }

  /*
   * What a reader is told when a read was refused for its size: what it ran
   * into, by how much when the read's own bound is known, and what to change.
   */
  public static getReadLimitMessage(
    limit: QueryReadLimit,
    readLimits?: ClickhouseReadLimits | undefined,
  ): string {
    switch (limit) {
      case QueryReadLimit.Rows: {
        const rows: number | undefined = readLimits?.maxRowsToRead;

        return rows !== undefined
          ? `This query would read more than ${ClickhouseReadResult.formatRowCount(rows)}, more than one query may read. ${NARROW_THE_READ}`
          : `This query would read more rows than one query may read. ${NARROW_THE_READ}`;
      }
      case QueryReadLimit.Bytes: {
        const bytes: number | undefined = readLimits?.maxBytesToRead;

        return bytes !== undefined
          ? `This query would read more than ${ClickhouseReadResult.formatByteCount(bytes)} of data, more than one query may read. ${NARROW_THE_READ}`
          : `This query would read more data than one query may read. ${NARROW_THE_READ}`;
      }
      case QueryReadLimit.Result:
        return `This query's answer is larger than one query may return. Ask for fewer rows, or ${NARROW_THE_READ.charAt(0).toLowerCase()}${NARROW_THE_READ.substring(1)}`;
    }
  }

  public static toReadLimitException(
    limit: QueryReadLimit,
    readLimits?: ClickhouseReadLimits | undefined,
  ): QueryTooLargeException {
    logger.debug(
      `ClickHouse refused a read for its size (${limit}): ${JSON.stringify(readLimits || {})}`,
    );

    return new QueryTooLargeException(
      ClickhouseReadResult.getReadLimitMessage(limit, readLimits),
      limit,
    );
  }

  // What a reader is told when a read was stopped at its time limit.
  public static getTimeLimitMessage(timeLimitInSeconds?: number): string {
    const took: string =
      timeLimitInSeconds !== undefined
        ? `took longer than ${ClickhouseReadResult.formatSeconds(timeLimitInSeconds)}`
        : "took too long";

    return `This query ${took} and was stopped before it finished. Try a shorter time range or more specific filters.`;
  }

  public static toTimeLimitException(
    timeLimitInSeconds?: number,
  ): QueryTimeoutException {
    try {
      if (
        typeof Telemetry.isMetricsEnabled === "function" &&
        Telemetry.isMetricsEnabled() &&
        typeof AppMetrics.getDbTimeoutCounter === "function"
      ) {
        AppMetrics.getDbTimeoutCounter().add(1, {
          "db.system.name": DatabaseSystemName.ClickHouse,
          reason: "max_execution_time",
        });
      }
    } catch {
      // Metrics must never disrupt timeout translation.
    }

    logger.warn(
      timeLimitInSeconds !== undefined
        ? `ClickHouse read query exceeded max_execution_time (${timeLimitInSeconds}s) and was stopped.`
        : "ClickHouse read query exceeded its execution time limit and was stopped.",
    );

    return new QueryTimeoutException(
      ClickhouseReadResult.getTimeLimitMessage(timeLimitInSeconds),
    );
  }

  /*
   * Whether a read failed because ClickHouse did not answer at all: its
   * error, or one it was caused by or made of (a connection tried on each
   * address), carries a code of CLICKHOUSE_AWAY_ERROR_CODES.
   */
  public static isClickhouseAway(error: unknown, depth: number = 0): boolean {
    if (!error || typeof error !== "object" || depth > 3) {
      return false;
    }

    const failure: { code?: unknown; cause?: unknown; errors?: unknown } =
      error as { code?: unknown; cause?: unknown; errors?: unknown };

    if (
      typeof failure.code === "string" &&
      CLICKHOUSE_AWAY_ERROR_CODES.includes(failure.code)
    ) {
      return true;
    }

    if (
      Array.isArray(failure.errors) &&
      failure.errors.length > 0 &&
      failure.errors.every((each: unknown): boolean => {
        return ClickhouseReadResult.isClickhouseAway(each, depth + 1);
      })
    ) {
      return true;
    }

    return ClickhouseReadResult.isClickhouseAway(failure.cause, depth + 1);
  }

  /*
   * What a failed read is rethrown as: a stop at the time limit becomes a
   * QueryTimeoutException, a read refused for its size a
   * QueryTooLargeException (issue #12263), a ClickHouse that did not answer
   * a ServiceUnavailableException with Retry-After (#12798), everything
   * else is left as it is.
   */
  public static toReadError(
    error: unknown,
    options: ClickhouseReadOptions = {},
  ): unknown {
    if (
      error instanceof QueryTimeoutException ||
      error instanceof QueryTooLargeException
    ) {
      return error;
    }

    if (ClickhouseReadResult.isTimeLimitError(error)) {
      return ClickhouseReadResult.toTimeLimitException(
        options.timeLimitInSeconds,
      );
    }

    const readLimit: QueryReadLimit | null =
      ClickhouseReadResult.getReadLimit(error);

    if (readLimit) {
      return ClickhouseReadResult.toReadLimitException(
        readLimit,
        options.readLimits,
      );
    }

    if (ClickhouseReadResult.isClickhouseAway(error)) {
      return new ServiceUnavailableException(
        CLICKHOUSE_AWAY_MESSAGE,
        CLICKHOUSE_AWAY_RETRY_AFTER_SECONDS,
      );
    }

    return error;
  }

  /*
   * The code, type and message of a ClickHouse error text —
   * "Code: 159. DB::Exception: Timeout exceeded: ... (TIMEOUT_EXCEEDED)
   * (version 26.7.13.12 (official build))". Null when the text is not one.
   * Read with indexOf, not a pattern: it can sit at the end of megabytes of
   * rows.
   */
  public static parseErrorText(text: string): ClickhouseErrorDetails | null {
    const codeStart: number = text.indexOf("Code: ");

    if (codeStart < 0) {
      return null;
    }

    let codeEnd: number = codeStart + "Code: ".length;
    let code: string = "";

    while (codeEnd < text.length) {
      const character: string = text.charAt(codeEnd);

      if (character < "0" || character > "9") {
        break;
      }

      code += character;
      codeEnd++;
    }

    if (!code) {
      return null;
    }

    return {
      code: code,
      type: ClickhouseReadResult.readErrorType(text, codeEnd),
      message: text.substring(codeStart).trim(),
    };
  }

  /*
   * One FORMAT JSON answer, read whole: the document when it is complete and
   * carries no error, otherwise the error that ended it (see the top of this
   * file). `exceptionTag` is the X-ClickHouse-Exception-Tag header, which
   * frames an error written after the rows.
   */
  public static readJson<T = unknown>(
    text: string,
    options: ClickhouseReadOptions & {
      exceptionTag?: string | undefined;
    } = {},
  ): T {
    let document: unknown = undefined;
    let isWhole: boolean = false;

    try {
      document = JSON.parse(text);
      isWhole = true;
    } catch {
      isWhole = false;
    }

    if (isWhole) {
      ClickhouseReadResult.throwIfDocumentCarriesError(document, options);
      return document as T;
    }

    const trailingError: ClickhouseErrorDetails | null =
      ClickhouseReadResult.readTrailingError(text, options.exceptionTag);

    if (trailingError) {
      throw ClickhouseReadResult.toReadError(
        ClickhouseReadResult.toClickhouseError(trailingError),
        options,
      );
    }

    throw ClickhouseReadResult.toIncompleteAnswerError(options);
  }

  /*
   * Makes a result set's json() read the answer the way readJson does. The
   * same object is handed back — its query_id, headers and stream untouched
   * — with json() replaced on the instance.
   */
  public static guard<TResultSet>(
    resultSet: TResultSet,
    options: ClickhouseReadOptions = {},
  ): TResultSet {
    if (!resultSet || typeof resultSet !== "object") {
      return resultSet;
    }

    const readable: JsonReadableResultSet =
      resultSet as unknown as JsonReadableResultSet;

    if (typeof readable.json !== "function") {
      return resultSet;
    }

    const readText: (() => Promise<string>) | null =
      typeof readable.text === "function"
        ? readable.text.bind(resultSet)
        : null;
    const readDocument: () => Promise<unknown> = readable.json.bind(resultSet);

    readable.json = async (): Promise<unknown> => {
      /*
       * A stand-in without text() (a test double) is read the old way, but a
       * broken answer still surfaces as what it is.
       */
      if (!readText) {
        let document: unknown;

        try {
          document = await readDocument();
        } catch (error) {
          throw error instanceof SyntaxError
            ? ClickhouseReadResult.toIncompleteAnswerError(options)
            : ClickhouseReadResult.toReadError(error, options);
        }

        ClickhouseReadResult.throwIfDocumentCarriesError(document, options);
        return document;
      }

      let text: string;

      try {
        text = await readText();
      } catch (error) {
        throw ClickhouseReadResult.toReadError(error, options);
      }

      return ClickhouseReadResult.readJson(text, {
        ...options,
        exceptionTag: ClickhouseReadResult.readHeader(
          readable.response_headers,
          "x-clickhouse-exception-tag",
        ),
      });
    };

    return resultSet;
  }

  /*
   * A read's text asking for ROWS_FORMAT, as the client's query() asks for
   * the format it is given: trailing semicolons taken off, then the clause.
   */
  public static withRowsFormat(query: string): string {
    let text: string = query.trim();

    while (text.endsWith(";")) {
      text = text.substring(0, text.length - 1).trimEnd();
    }

    return `${text}\nFORMAT ${ROWS_FORMAT}`;
  }

  /*
   * One ROWS_FORMAT answer, read as it arrives (see ROWS_FORMAT): each row,
   * keyed by its column names as a FORMAT JSON row is, handed to onRow in
   * the order ClickHouse wrote it, the event loop handed back between rows
   * once the budget is spent. Resolves once the answer is whole; otherwise
   * throws the error that ended it, as readJson would. `body` is the
   * response's bytes in the chunks they arrive in, split anywhere: inside a
   * row, inside a character.
   */
  public static async readRows(
    body: AsyncIterable<unknown>,
    onRow: (row: JSONObject) => void,
    options: ClickhouseRowsReadOptions = {},
  ): Promise<ClickhouseRowsRead> {
    const encoding: string = (options.contentEncoding || "")
      .trim()
      .toLowerCase();

    if (encoding === "gzip") {
      return await ClickhouseReadResult.readGzippedRows(body, onRow, options);
    }

    if (encoding && encoding !== "identity") {
      await ClickhouseReadResult.releaseBody(body);
      throw new Error(`Unexpected encoding: ${options.contentEncoding}`);
    }

    const budget: EventLoopBudget = options.budget || new EventLoopBudget();
    const state: RowsReadState = {
      columns: null,
      rowCount: 0,
      errorBlock: null,
      partial: [],
    };
    const chunks: AsyncIterator<unknown> = body[Symbol.asyncIterator]();
    let isBodyOver: boolean = false;

    try {
      for (;;) {
        let next: IteratorResult<unknown>;

        try {
          next = await chunks.next();
        } catch (error) {
          isBodyOver = true;
          throw ClickhouseReadResult.toBodyError(
            error,
            state,
            options,
            ClickhouseReadResult.drainReadableBuffer(body),
          );
        }

        if (next.done) {
          isBodyOver = true;
          break;
        }

        await ClickhouseReadResult.consumeChunk(
          ClickhouseReadResult.toBuffer(next.value),
          state,
          onRow,
          options,
          budget,
        );
      }

      return ClickhouseReadResult.finishRows(state, options);
    } finally {
      if (!isBodyOver) {
        /*
         * Stopped before the body ended (an error, a row onRow refused):
         * the rest is not read, and the response is let go.
         */
        try {
          await chunks.return?.();
        } catch {
          // What it was stopped for is what is thrown.
        }
      }
    }
  }

  /*
   * Reads a gzip-compressed ROWS_FORMAT body while keeping ClickHouse 26.x's
   * trailing __exception__ block intact (#11983). @clickhouse/client's own
   * stream.pipeline(response, zlib.createGunzip()) destroys gunzip the moment
   * ClickHouse drops the TCP connection without the HTTP chunked terminator,
   * discarding compressed chunks still sitting in the HTTP response buffer or
   * inside gunzip. Here we pump the raw stream into gunzip ourselves: on a
   * raw stream error we drain any buffered compressed bytes from the HTTP
   * stream into gunzip and end() gunzip (never destroy it) so the trailing
   * __exception__ block flushes out cleanly before we report the failure.
   */
  private static async readGzippedRows(
    rawBody: AsyncIterable<unknown>,
    onRow: (row: JSONObject) => void,
    options: ClickhouseRowsReadOptions,
  ): Promise<ClickhouseRowsRead> {
    const budget: EventLoopBudget = options.budget || new EventLoopBudget();
    const state: RowsReadState = {
      columns: null,
      rowCount: 0,
      errorBlock: null,
      partial: [],
    };
    const gunzip: zlib.Gunzip = zlib.createGunzip();
    const rawChunks: AsyncIterator<unknown> = rawBody[Symbol.asyncIterator]();
    const gunzipChunks: AsyncIterator<unknown> = gunzip[Symbol.asyncIterator]();

    let rawError: unknown = undefined;
    let hasRawError: boolean = false;
    let isRawOver: boolean = false;
    let isWaitingOnRawNext: boolean = false;
    let isStopped: boolean = false;

    const pump: Promise<void> = (async (): Promise<void> => {
      try {
        for (;;) {
          if (isStopped) {
            break;
          }

          let next: IteratorResult<unknown>;

          try {
            isWaitingOnRawNext = true;
            next = await rawChunks.next();
          } catch (error) {
            isRawOver = true;

            if (isStopped) {
              return;
            }

            hasRawError = true;
            rawError = error;

            for (const buffered of ClickhouseReadResult.drainReadableBuffer(
              rawBody,
            )) {
              if (
                gunzip.destroyed ||
                gunzip.writableEnded ||
                gunzip.errored !== null
              ) {
                break;
              }

              gunzip.write(buffered);
            }

            if (
              !gunzip.destroyed &&
              !gunzip.writableEnded &&
              gunzip.errored === null
            ) {
              gunzip.end();
            }

            return;
          } finally {
            isWaitingOnRawNext = false;
          }

          if (next.done) {
            isRawOver = true;

            if (
              !isStopped &&
              !gunzip.destroyed &&
              !gunzip.writableEnded &&
              gunzip.errored === null
            ) {
              gunzip.end();
            }

            return;
          }

          if (
            isStopped ||
            gunzip.destroyed ||
            gunzip.writableEnded ||
            gunzip.errored !== null
          ) {
            return;
          }

          const chunk: Buffer = ClickhouseReadResult.toBuffer(next.value);

          if (!gunzip.write(chunk)) {
            await ClickhouseReadResult.waitForWritableDrain(gunzip);
          }
        }
      } finally {
        if (!isRawOver) {
          try {
            await rawChunks.return?.();
          } catch {
            // What the read stopped for is what is thrown.
          }
        }
      }
    })();

    const trailingTail: Array<Buffer> = [];
    let trailingBytes: number = 0;

    const appendTrailingChunk: (chunk: Buffer) => void = (
      chunk: Buffer,
    ): void => {
      trailingTail.push(chunk);
      trailingBytes += chunk.length;

      let dropped: boolean = false;

      // Keep the whole block once started, else cap to the trailing window.
      while (
        state.errorBlock === null &&
        trailingTail.length > 1 &&
        trailingBytes - trailingTail[0]!.length >= MAX_TRAILING_ERROR_BYTES
      ) {
        trailingBytes -= trailingTail.shift()!.length;
        dropped = true;
      }

      if (dropped) {
        state.partial = [];
      }
    };

    let isGunzipOver: boolean = false;

    try {
      for (;;) {
        let next: IteratorResult<unknown>;

        try {
          next = await gunzipChunks.next();
        } catch (gunzipError) {
          isGunzipOver = true;
          isStopped = true;

          if (
            isWaitingOnRawNext &&
            !isRawOver &&
            ClickhouseReadResult.hasDestroy(rawBody)
          ) {
            rawBody.destroy();
          }

          await pump;

          for (const buffered of ClickhouseReadResult.drainReadableBuffer(
            gunzip,
          )) {
            appendTrailingChunk(buffered);
          }

          if (hasRawError) {
            throw ClickhouseReadResult.toBodyError(
              rawError,
              state,
              options,
              trailingTail,
            );
          }

          throw ClickhouseReadResult.toGzipBodyError(
            gunzipError,
            state,
            options,
            trailingTail,
          );
        }

        if (next.done) {
          isGunzipOver = true;
          break;
        }

        const chunk: Buffer = ClickhouseReadResult.toBuffer(next.value);

        if (hasRawError) {
          appendTrailingChunk(chunk);
          continue;
        }

        await ClickhouseReadResult.consumeChunk(
          chunk,
          state,
          onRow,
          options,
          budget,
        );
      }

      await pump;

      if (hasRawError) {
        throw ClickhouseReadResult.toBodyError(
          rawError,
          state,
          options,
          trailingTail,
        );
      }

      return ClickhouseReadResult.finishRows(state, options);
    } finally {
      isStopped = true;

      if (!isGunzipOver) {
        gunzip.destroy();
      }

      if (
        isWaitingOnRawNext &&
        !isRawOver &&
        ClickhouseReadResult.hasDestroy(rawBody)
      ) {
        rawBody.destroy();
      }

      await pump;
    }
  }

  private static async consumeChunk(
    chunk: Buffer,
    state: RowsReadState,
    onRow: (row: JSONObject) => void,
    options: ClickhouseRowsReadOptions,
    budget: EventLoopBudget,
  ): Promise<void> {
    let start: number = 0;
    let newline: number = chunk.indexOf(NEWLINE_BYTE);

    while (newline !== -1) {
      ClickhouseReadResult.readLine(
        ClickhouseReadResult.takeLine(state, chunk, start, newline),
        state,
        onRow,
        options,
      );
      start = newline + 1;

      if (budget.isSpent()) {
        await budget.handBack();
      }

      newline = chunk.indexOf(NEWLINE_BYTE, start);
    }

    if (start < chunk.length) {
      state.partial.push(chunk.subarray(start));
    }
  }

  private static waitForWritableDrain(stream: zlib.Gunzip): Promise<void> {
    return new Promise<void>((resolve: () => void) => {
      if (
        stream.destroyed ||
        stream.closed ||
        stream.writableEnded ||
        stream.errored !== null
      ) {
        resolve();
        return;
      }

      const done: () => void = (): void => {
        stream.removeListener("drain", done);
        stream.removeListener("close", done);
        stream.removeListener("error", done);
        resolve();
      };

      stream.once("drain", done);
      stream.once("close", done);
      stream.once("error", done);
    });
  }

  private static hasDestroy(
    body: unknown,
  ): body is { destroy: (error?: Error) => unknown } {
    return (
      Boolean(body) &&
      typeof body === "object" &&
      typeof (body as { destroy?: unknown }).destroy === "function"
    );
  }

  private static async releaseBody(
    body: AsyncIterable<unknown>,
  ): Promise<void> {
    if (ClickhouseReadResult.hasDestroy(body)) {
      try {
        body.destroy();
        return;
      } catch {
        // Fall through to iterator cleanup.
      }
    }

    try {
      await body[Symbol.asyncIterator]().return?.();
    } catch {
      // Best effort cleanup.
    }
  }

  /*
   * Pulls any unread chunks already buffered inside a Node Readable after its
   * async iterator threw (#11983). When ClickHouse 26.x writes its trailing
   * __exception__ block and closes TCP without the HTTP chunked terminator,
   * Node's HTTP parser pushes the remaining bytes (including the block) into
   * IncomingMessage's readable buffer and immediately destroys the stream
   * with ECONNRESET ("aborted"). Readable[Symbol.asyncIterator]() then
   * rejects the next next() call without delivering those buffered chunks,
   * even though stream.read() still yields them.
   */
  private static drainReadableBuffer(body: unknown): Array<Buffer> {
    if (
      !body ||
      typeof body !== "object" ||
      typeof (body as { read?: unknown }).read !== "function"
    ) {
      return [];
    }

    const readable: {
      read: () => unknown;
      readableLength?: unknown;
    } = body as {
      read: () => unknown;
      readableLength?: unknown;
    };
    const hasLength: boolean = typeof readable.readableLength === "number";
    const drained: Array<Buffer> = [];

    try {
      while (!hasLength || (readable.readableLength as number) > 0) {
        const chunk: unknown = readable.read();

        if (chunk === null) {
          break;
        }

        drained.push(ClickhouseReadResult.toBuffer(chunk));
      }
    } catch {
      // Best effort: never mask the error that ended the read.
    }

    return drained;
  }

  // A chunk of a response body as bytes.
  private static toBuffer(chunk: unknown): Buffer {
    if (Buffer.isBuffer(chunk)) {
      return chunk;
    }

    if (chunk instanceof Uint8Array) {
      return Buffer.from(chunk.buffer, chunk.byteOffset, chunk.byteLength);
    }

    return Buffer.from(String(chunk), "utf8");
  }

  /*
   * The text of the line that ends at `end` in `chunk`: what came of it in
   * earlier chunks, then this one's part. Lines are cut at their newline
   * byte, which UTF-8 never uses inside a character, and decoded whole.
   */
  private static takeLine(
    state: RowsReadState,
    chunk: Buffer,
    start: number,
    end: number,
  ): string {
    if (state.partial.length === 0) {
      return chunk.toString("utf8", start, end);
    }

    state.partial.push(chunk.subarray(start, end));
    const text: string = Buffer.concat(state.partial).toString("utf8");
    state.partial = [];

    return text;
  }

  private static readLine(
    text: string,
    state: RowsReadState,
    onRow: (row: JSONObject) => void,
    options: ClickhouseRowsReadOptions,
  ): void {
    if (state.errorBlock !== null) {
      state.errorBlock += `${text}\n`;
      return;
    }

    const line: string = text.endsWith("\r")
      ? text.substring(0, text.length - 1)
      : text;

    if (line === EXCEPTION_MARKER) {
      state.errorBlock = `${text}\n`;
      return;
    }

    // The line break a 26.x error block opens with: never a row.
    if (line.length === 0) {
      return;
    }

    let value: unknown;

    try {
      value = JSON.parse(line);
    } catch {
      throw ClickhouseReadResult.toIncompleteAnswerError(options);
    }

    if (state.columns === null) {
      if (!ClickhouseReadResult.isListOfText(value)) {
        throw ClickhouseReadResult.toIncompleteAnswerError(options);
      }

      state.columns = value;
      return;
    }

    if (Array.isArray(value) && value.length === state.columns.length) {
      onRow(ClickhouseReadResult.toRow(state.columns, value));
      state.rowCount++;
      return;
    }

    const lateError: ClickhouseErrorDetails | null =
      ClickhouseReadResult.readErrorRow(value);

    if (lateError) {
      throw ClickhouseReadResult.toReadError(
        ClickhouseReadResult.toClickhouseError(lateError),
        options,
      );
    }

    throw ClickhouseReadResult.toIncompleteAnswerError(options);
  }

  private static isListOfText(value: unknown): value is Array<string> {
    return (
      Array.isArray(value) &&
      value.every((item: unknown): boolean => {
        return typeof item === "string";
      })
    );
  }

  /*
   * A row as FORMAT JSON writes it: its values keyed by their columns, a
   * later column of the same name over an earlier one, as JSON.parse does.
   */
  private static toRow(
    columns: Array<string>,
    values: Array<unknown>,
  ): JSONObject {
    const row: JSONObject = {};

    for (let index: number = 0; index < columns.length; index++) {
      const column: string = columns[index]!;

      if (column === "__proto__") {
        // A key of its own, as JSON.parse makes it - never the prototype.
        Object.defineProperty(row, column, {
          value: values[index],
          enumerable: true,
          writable: true,
          configurable: true,
        });
        continue;
      }

      row[column] = values[index] as JSONObject[string];
    }

    return row;
  }

  /*
   * 24.x's error after the rows: a row of one value, the error's text - or,
   * in a format of objects, {"exception": "..."}. Null for anything else.
   */
  private static readErrorRow(value: unknown): ClickhouseErrorDetails | null {
    let text: unknown = undefined;

    if (Array.isArray(value)) {
      text = value.length === 1 ? value[0] : undefined;
    } else if (value && typeof value === "object") {
      text = (value as { exception?: unknown }).exception;
    }

    if (typeof text !== "string" || !text.trim()) {
      return null;
    }

    return ClickhouseReadResult.parseErrorText(text);
  }

  // The answer once its body has ended: whole, or the error that ended it.
  private static finishRows(
    state: RowsReadState,
    options: ClickhouseRowsReadOptions,
  ): ClickhouseRowsRead {
    const rest: string =
      state.partial.length > 0
        ? Buffer.concat(state.partial).toString("utf8")
        : "";
    state.partial = [];

    if (state.errorBlock !== null) {
      const details: ClickhouseErrorDetails | null =
        ClickhouseReadResult.readTrailingError(
          state.errorBlock + rest,
          options.exceptionTag,
        );

      throw details
        ? ClickhouseReadResult.toReadError(
            ClickhouseReadResult.toClickhouseError(details),
            options,
          )
        : ClickhouseReadResult.toIncompleteAnswerError(options);
    }

    /*
     * Every row ends in a newline: text after the last one is a row the
     * answer was cut off in, whether or not what came of it parses.
     */
    if (rest.trim().length > 0 || state.columns === null) {
      throw ClickhouseReadResult.toIncompleteAnswerError(options);
    }

    return { columns: state.columns, rowCount: state.rowCount };
  }

  /*
   * What a body that failed part way is reported as: the error ClickHouse
   * wrote before it let the connection go, when the whole of its block came
   * (26.x drops the connection right after it — including bytes that were
   * already buffered on the stream when Node aborted it, #11983), else the
   * failure itself.
   */
  private static toBodyError(
    error: unknown,
    state: RowsReadState,
    options: ClickhouseRowsReadOptions,
    trailingChunks: Array<Buffer> = [],
  ): unknown {
    const trailingError: ClickhouseErrorDetails | null =
      ClickhouseReadResult.readBodyTrailingError(
        state,
        options,
        trailingChunks,
      );

    if (trailingError) {
      return ClickhouseReadResult.toReadError(
        ClickhouseReadResult.toClickhouseError(trailingError),
        options,
      );
    }

    return ClickhouseReadResult.toReadError(error, options);
  }

  /*
   * A gzip stream that failed while the raw HTTP body itself ended cleanly:
   * still check for a trailing ClickHouse block first; otherwise a truncated
   * or empty gzip stream (Z_BUF_ERROR) is an incomplete answer, as it is
   * uncompressed.
   */
  private static toGzipBodyError(
    gunzipError: unknown,
    state: RowsReadState,
    options: ClickhouseRowsReadOptions,
    trailingChunks: Array<Buffer>,
  ): unknown {
    const trailingError: ClickhouseErrorDetails | null =
      ClickhouseReadResult.readBodyTrailingError(
        state,
        options,
        trailingChunks,
      );

    if (trailingError) {
      return ClickhouseReadResult.toReadError(
        ClickhouseReadResult.toClickhouseError(trailingError),
        options,
      );
    }

    if (
      gunzipError &&
      typeof gunzipError === "object" &&
      (gunzipError as { code?: unknown }).code === "Z_BUF_ERROR"
    ) {
      return ClickhouseReadResult.toIncompleteAnswerError(options);
    }

    return ClickhouseReadResult.toReadError(gunzipError, options);
  }

  private static readBodyTrailingError(
    state: RowsReadState,
    options: ClickhouseRowsReadOptions,
    trailingChunks: Array<Buffer>,
  ): ClickhouseErrorDetails | null {
    const buffered: Array<Buffer> = [...state.partial, ...trailingChunks];
    state.partial = [];

    if (state.errorBlock === null && buffered.length === 0) {
      return null;
    }

    const tail: string =
      (state.errorBlock ?? "") +
      (buffered.length > 0 ? Buffer.concat(buffered).toString("utf8") : "");

    return ClickhouseReadResult.readTrailingError(tail, options.exceptionTag);
  }

  // 24.x writes an error that came after the rows into the document itself.
  private static throwIfDocumentCarriesError(
    document: unknown,
    options: ClickhouseReadOptions,
  ): void {
    if (!document || typeof document !== "object" || Array.isArray(document)) {
      return;
    }

    const exception: unknown = (document as { exception?: unknown }).exception;

    if (typeof exception !== "string" || !exception.trim()) {
      return;
    }

    const details: ClickhouseErrorDetails = ClickhouseReadResult.parseErrorText(
      exception,
    ) || { code: "", type: "", message: exception.trim() };

    throw ClickhouseReadResult.toReadError(
      ClickhouseReadResult.toClickhouseError(details),
      options,
    );
  }

  /*
   * An answer that ended before its document did, with no error in it: what
   * 'break' sends for a read it stopped at the time limit. Without a time
   * limit there is no such stop, so it is not called one.
   */
  private static toIncompleteAnswerError(
    options: ClickhouseReadOptions,
  ): Error {
    if (options.timeLimitInSeconds !== undefined) {
      return ClickhouseReadResult.toTimeLimitException(
        options.timeLimitInSeconds,
      );
    }

    return new ServerException(
      "The database's answer to this query ended before it was complete.",
    );
  }

  /*
   * The error 25.x and later write after the rows (lines end in \r\n, the
   * message's own in \n):
   *
   *   __exception__
   *   <tag>
   *   Code: 159. DB::Exception: ... (TIMEOUT_EXCEEDED) (version ...)
   *   <length> <tag>
   *   __exception__
   *
   * It is only ever the end of the body, so only the end is read: the
   * nearest marker before the closing one opens it, as nothing in the block
   * can hold the marker. The tag, when the X-ClickHouse-Exception-Tag header
   * names it, has to frame the block on both sides, so a log line that ends
   * the body with the marker in it is not taken for an error.
   */
  private static readTrailingError(
    text: string,
    exceptionTag: string | undefined,
  ): ClickhouseErrorDetails | null {
    const body: string = text.trimEnd();

    if (!body.endsWith(EXCEPTION_MARKER)) {
      return null;
    }

    const closingMarker: number = body.length - EXCEPTION_MARKER.length;
    const openingMarker: number = body.lastIndexOf(
      EXCEPTION_MARKER,
      closingMarker - 1,
    );

    if (openingMarker < 0) {
      return null;
    }

    const lines: Array<string> = ClickhouseReadResult.toLines(
      body.substring(openingMarker + EXCEPTION_MARKER.length, closingMarker),
    );

    if (lines.length < 3) {
      return null;
    }

    if (
      exceptionTag &&
      (lines[0] !== exceptionTag ||
        !lines[lines.length - 1]!.endsWith(` ${exceptionTag}`))
    ) {
      return null;
    }

    return ClickhouseReadResult.parseErrorText(lines.slice(1, -1).join("\n"));
  }

  // Non-empty lines, each without the \r of a \r\n ending.
  private static toLines(text: string): Array<string> {
    return text
      .split("\n")
      .map((line: string): string => {
        return line.endsWith("\r") ? line.substring(0, line.length - 1) : line;
      })
      .filter((line: string): boolean => {
        return line.length > 0;
      });
  }

  private static toClickhouseError(
    details: ClickhouseErrorDetails,
  ): ClickHouseError {
    return new ClickHouseError({
      code: details.code,
      type: details.type,
      message: details.message,
    });
  }

  /*
   * The error type is the last all-caps word in parentheses: the message
   * itself can hold parentheses, and "(version ...)" follows the type.
   */
  private static readErrorType(text: string, from: number): string {
    let close: number = text.lastIndexOf(")");

    while (close > from) {
      const open: number = text.lastIndexOf("(", close);

      if (open < from) {
        return "";
      }

      const word: string = text.substring(open + 1, close);

      if (ERROR_TYPE_PATTERN.test(word)) {
        return word;
      }

      close = text.lastIndexOf(")", open);
    }

    return "";
  }

  /*
   * A positive whole-number setting of a read: the statement's own clause,
   * which wins over anything sent beside the query, else the per-call
   * settings' value, a number or a string.
   */
  private static readSetting(
    query: string,
    setting: string,
    fromSettings: unknown,
  ): number | undefined {
    const fromQuery: number | undefined =
      ClickhouseReadResult.readSettingFromQuery(query, setting);

    if (fromQuery !== undefined) {
      return fromQuery;
    }

    if (fromSettings === undefined || fromSettings === null) {
      return undefined;
    }

    const value: number = Number(fromSettings);

    return Number.isFinite(value) && value > 0 ? value : undefined;
  }

  private static readSettingFromQuery(
    query: string,
    setting: string,
  ): number | undefined {
    const at: number = query.lastIndexOf(setting);

    if (at < 0) {
      return undefined;
    }

    let index: number = at + setting.length;

    while (query.charAt(index) === " ") {
      index++;
    }

    if (query.charAt(index) !== "=") {
      return undefined;
    }

    index++;

    while (query.charAt(index) === " ") {
      index++;
    }

    let digits: string = "";

    while (query.charAt(index) >= "0" && query.charAt(index) <= "9") {
      digits += query.charAt(index);
      index++;
    }

    const seconds: number = Number(digits);

    return digits && seconds > 0 ? seconds : undefined;
  }

  public static readHeader(
    headers: ResponseHeaderValues | undefined,
    name: string,
  ): string | undefined {
    const value: string | Array<string> | undefined = headers?.[name];

    if (Array.isArray(value)) {
      return value[0] || undefined;
    }

    return value || undefined;
  }

  private static formatSeconds(seconds: number): string {
    return seconds === 1 ? "1 second" : `${seconds} seconds`;
  }

  /*
   * 500000000 as "500 million rows", 1500000 as "1.5 million rows", 100000
   * as "100,000 rows", 1 as "1 row".
   */
  private static formatRowCount(rows: number): string {
    for (const [size, word] of [
      [1_000_000_000, "billion"],
      [1_000_000, "million"],
    ] as Array<[number, string]>) {
      if (rows >= size) {
        return `${Number((rows / size).toFixed(1))} ${word} rows`;
      }
    }

    const count: number = Math.floor(rows);

    return `${count.toLocaleString("en-US")} ${count === 1 ? "row" : "rows"}`;
  }

  /*
   * 10737418240 as "10 GiB", 1610612736 as "1.5 GiB", 1000 as "1,000 bytes",
   * 1 as "1 byte". A figure and its unit's symbol are joined by a no-break
   * space, so a line never breaks between them (Types/NoBreakSpaces).
   */
  private static formatByteCount(bytes: number): string {
    const units: Array<string> = ["KiB", "MiB", "GiB", "TiB"];
    let unit: string | null = null;
    let value: number = bytes;

    for (const next of units) {
      if (value < BYTES_IN_A_KIBIBYTE) {
        break;
      }

      value = value / BYTES_IN_A_KIBIBYTE;
      unit = next;
    }

    if (unit) {
      return `${Number(value.toFixed(1))}${NO_BREAK_SPACE}${unit}`;
    }

    const count: number = Math.floor(bytes);

    return `${count.toLocaleString("en-US")} ${count === 1 ? "byte" : "bytes"}`;
  }
}
