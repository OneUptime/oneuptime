import ClickhouseReadResult, {
  CLICKHOUSE_AWAY_MESSAGE,
  CLICKHOUSE_AWAY_RETRY_AFTER_SECONDS,
  ClickhouseErrorDetails,
  ClickhouseReadLimits,
} from "../../../../Server/Utils/AnalyticsDatabase/ClickhouseReadResult";
import QueryTimeoutException from "../../../../Types/Exception/QueryTimeoutException";
import QueryTooLargeException, {
  QueryReadLimit,
} from "../../../../Types/Exception/QueryTooLargeException";
import TimeoutException from "../../../../Types/Exception/TimeoutException";
import ServerException from "../../../../Types/Exception/ServerException";
import ServiceUnavailableException from "../../../../Types/Exception/ServiceUnavailableException";
import ExceptionCode from "../../../../Types/Exception/ExceptionCode";
import ErrorClass, {
  declaredErrorClass,
} from "../../../../Types/Telemetry/ErrorClass";
import { ClickHouseError } from "@clickhouse/client";
import { describe, expect, test } from "@jest/globals";
import { NO_BREAK_SPACE } from "../../../../Types/NoBreakSpaces";
import { FastestRun, fastestRun } from "../../../Helpers/FastestRun";

/*
 * Reading a ClickHouse answer (issue #4707).
 *
 * A log search that ran into the 45 s query limit failed with a bare
 * "Server Error": ClickHouse answers a read it stops in ways JSON.parse
 * cannot read, and the SyntaxError reached the API as a 500 and the span as
 * a code fault. These tests feed the reader each of those answers, byte for
 * byte as ClickHouse 24.8 and 26.7 sent them (captured from a real server),
 * and pin what each becomes:
 *
 *   - a stop at the time limit, however it arrives, is a
 *     QueryTimeoutException: 504, Infrastructure, and a message that names
 *     the limit and says what to try;
 *   - any other error ClickHouse reports, before or after the rows, is a
 *     ClickHouseError with its code and type;
 *   - a document is only handed back when it is whole and carries no error,
 *     so partial rows never pass for a complete answer.
 */

const LIMIT_MESSAGE_45: string =
  "This query took longer than 45 seconds and was stopped before it finished. Try a shorter time range or more specific filters.";

// ClickHouse 26.7's message for a read stopped by max_execution_time.
const TIMEOUT_TEXT_26: string =
  "Code: 159. DB::Exception: Timeout exceeded: elapsed 1061.890 ms, maximum: 1000 ms. (TIMEOUT_EXCEEDED) (version 26.7.13.12 (official build))";

// ClickHouse 24.8's.
const TIMEOUT_TEXT_24: string =
  "Code: 159. DB::Exception: Timeout exceeded: elapsed 1.000686372 seconds, maximum: 1. (TIMEOUT_EXCEEDED) (version 24.8.14.39 (official build))";

const MEMORY_TEXT_26: string =
  "Code: 241. DB::Exception: (total) memory limit exceeded: would use 3.00 GiB (attempt to allocate chunk of 4.00 MiB), maximum: 3.00 GiB. (MEMORY_LIMIT_EXCEEDED) (version 26.7.13.12 (official build))";

/*
 * ClickHouse 26.7.38's answers to a read refused for its size (issue
 * #12263), as its HTTP interface sent them (status 500, with the code in
 * X-ClickHouse-Exception-Code): a newest-first page of a 7-day window under
 * the interactive tier's 500 million rows, a filtered count under its 10 GiB,
 * and a page of 101 rows under max_result_rows = 100.
 */
const TOO_MANY_ROWS_TEXT_26: string =
  "Code: 158. DB::Exception: Limit for rows or bytes to read exceeded, max rows: 500.00 million, current rows: 519.37 million: While executing MergeTreeSelect(pool: ReadPoolInOrder, algorithm: InReverseOrder). (TOO_MANY_ROWS) (version 26.7.38.18 (official build))";
const TOO_MANY_BYTES_TEXT_26: string =
  "Code: 307. DB::Exception: Limit for rows or bytes to read exceeded, max bytes: 10.00 GiB, current bytes: 10.04 GiB: While executing MergeTreeSelect(pool: ReadPool, algorithm: Thread). (TOO_MANY_BYTES) (version 26.7.38.18 (official build))";
const TOO_MANY_RESULT_ROWS_TEXT_26: string =
  "Code: 396. DB::Exception: Limit for result exceeded, max rows: 100.00, current rows: 101.00. (TOO_MANY_ROWS_OR_BYTES) (version 26.7.38.18 (official build))";

const ROWS_MESSAGE_500M: string =
  "This query would read more than 500 million rows, more than one query may read. Try a shorter time range or more specific filters.";
const BYTES_MESSAGE_10G: string = `This query would read more than 10${NO_BREAK_SPACE}GiB of data, more than one query may read. Try a shorter time range or more specific filters.`;
const RESULT_MESSAGE: string =
  "This query's answer is larger than one query may return. Ask for fewer rows, or try a shorter time range or more specific filters.";

const TAG: string = "daphbodqqsmhrswr";

// The first rows of a FORMAT JSON answer, as the server streams them.
const STREAMED_ROWS: string =
  '{\n\t"meta":\n\t[\n\t\t{\n\t\t\t"name": "id",\n\t\t\t"type": "String"\n\t\t}\n\t],\n\n\t"data":\n\t[\n\t\t{\n\t\t\t"id": "44337"\n\t\t},\n\t\t{\n\t\t\t"id": "44347"\n\t\t}';

/*
 * How 26.x ends a body whose query failed after rows were sent: \r\n
 * between the frame's lines, \n inside the message, then the length of the
 * message and the tag again.
 */
function exceptionBlock(message: string, tag: string = TAG): string {
  return `\r\n__exception__\r\n${tag}\r\n${message}\n${message.length + 1} ${tag}\r\n__exception__\r\n`;
}

const WHOLE_DOCUMENT: string =
  '{\n\t"meta": [{"name": "count", "type": "UInt64"}],\n\t"data": [{"count": 42}],\n\t"rows": 1,\n\t"statistics": {"elapsed": 0.01, "rows_read": 42, "bytes_read": 336}\n}\n';

function capture(work: () => unknown): unknown {
  try {
    work();
  } catch (error) {
    return error;
  }

  throw new Error("Expected the read to fail, and it succeeded.");
}

async function captureAsync(work: () => Promise<unknown>): Promise<unknown> {
  try {
    await work();
  } catch (error) {
    return error;
  }

  throw new Error("Expected the read to fail, and it succeeded.");
}

function expectStoppedAtLimit(error: unknown, message: string): void {
  expect(error).toBeInstanceOf(QueryTimeoutException);
  expect(error).toBeInstanceOf(TimeoutException);
  expect((error as QueryTimeoutException).code).toBe(504);
  expect((error as QueryTimeoutException).message).toBe(message);
}

describe("ClickhouseReadResult.isTimeLimitError", () => {
  test.each([
    ["TIMEOUT_EXCEEDED (159)", { code: "159", type: "TIMEOUT_EXCEEDED" }],
    ["TOO_SLOW (160)", { code: "160", type: "TOO_SLOW" }],
    ["a code without a type", { code: "159" }],
    ["a type without a code", { type: "TOO_SLOW" }],
  ])(
    "%s is a stop at the time limit",
    (_name: string, error: Record<string, unknown>) => {
      expect(ClickhouseReadResult.isTimeLimitError(error)).toBe(true);
      expect(
        ClickhouseReadResult.isTimeLimitError(
          new ClickHouseError({
            message: "stopped",
            code: (error as { code?: string }).code || "",
            type: (error as { type?: string }).type || "",
          }),
        ),
      ).toBe(true);
    },
  );

  test("the QueryTimeoutException a stop becomes is one too", () => {
    expect(
      ClickhouseReadResult.isTimeLimitError(
        new QueryTimeoutException(LIMIT_MESSAGE_45),
      ),
    ).toBe(true);
  });

  test.each([
    ["a syntax error", { code: "62", type: "SYNTAX_ERROR" }],
    ["a memory limit", { code: "241", type: "MEMORY_LIMIT_EXCEEDED" }],
    ["a code as a number", { code: 159 }],
    ["a plain Error", new Error("Timeout error.")],
    ["a SyntaxError", new SyntaxError("Unexpected end of JSON input")],
    ["a job timeout", new TimeoutException("Job Timeout")],
    ["null", null],
    ["a string", "159"],
  ])("%s is not", (_name: string, error: unknown) => {
    expect(ClickhouseReadResult.isTimeLimitError(error)).toBe(false);
  });
});

describe("ClickhouseReadResult.getTimeLimitInSeconds", () => {
  test("reads the SETTINGS clause getQuerySettings appends", () => {
    expect(
      ClickhouseReadResult.getTimeLimitInSeconds(
        "SELECT 1 FROM t WHERE TRUE SETTINGS max_execution_time = 45, timeout_overflow_mode = 'throw', max_memory_usage = 3221225472",
      ),
    ).toBe(45);
  });

  test("reads the hand-written form and odd spacing", () => {
    expect(
      ClickhouseReadResult.getTimeLimitInSeconds(
        "SELECT 1 SETTINGS max_execution_time=30",
      ),
    ).toBe(30);
    expect(
      ClickhouseReadResult.getTimeLimitInSeconds(
        "SELECT 1 SETTINGS max_execution_time   =   120",
      ),
    ).toBe(120);
  });

  test("the last one wins: the outer SETTINGS follow any subquery's", () => {
    expect(
      ClickhouseReadResult.getTimeLimitInSeconds(
        "SELECT * FROM (SELECT 1 SETTINGS max_execution_time = 5) SETTINGS max_execution_time = 45",
      ),
    ).toBe(45);
  });

  test("falls back to the per-call settings, a number or a string", () => {
    expect(
      ClickhouseReadResult.getTimeLimitInSeconds("SELECT 1", {
        max_execution_time: 1800,
      }),
    ).toBe(1800);
    expect(
      ClickhouseReadResult.getTimeLimitInSeconds("SELECT 1", {
        max_execution_time: "60" as unknown as number,
      }),
    ).toBe(60);
  });

  test("the statement's own clause wins over the per-call settings", () => {
    expect(
      ClickhouseReadResult.getTimeLimitInSeconds(
        "SELECT 1 SETTINGS max_execution_time = 45",
        { max_execution_time: 1800 },
      ),
    ).toBe(45);
  });

  test.each([
    ["no limit at all", "SELECT 1 FROM t", undefined],
    [
      "the name with no value",
      "SELECT 'max_execution_time' AS name",
      undefined,
    ],
    [
      "a zero limit (no limit)",
      "SELECT 1 SETTINGS max_execution_time = 0",
      undefined,
    ],
    [
      "a value that is not a number",
      "SELECT 1 SETTINGS max_execution_time = x",
      undefined,
    ],
  ])("%s has none", (_name: string, query: string, expected: unknown) => {
    expect(ClickhouseReadResult.getTimeLimitInSeconds(query)).toBe(expected);
  });

  test("a zero or invalid per-call limit is none", () => {
    expect(
      ClickhouseReadResult.getTimeLimitInSeconds("SELECT 1", {
        max_execution_time: 0,
      }),
    ).toBeUndefined();
    expect(
      ClickhouseReadResult.getTimeLimitInSeconds("SELECT 1", {
        max_execution_time: "soon" as unknown as number,
      }),
    ).toBeUndefined();
  });
});

describe("ClickhouseReadResult.getTimeLimitMessage", () => {
  test("names the limit and says what to try", () => {
    expect(ClickhouseReadResult.getTimeLimitMessage(45)).toBe(LIMIT_MESSAGE_45);
  });

  test("one second reads as one", () => {
    expect(ClickhouseReadResult.getTimeLimitMessage(1)).toBe(
      "This query took longer than 1 second and was stopped before it finished. Try a shorter time range or more specific filters.",
    );
  });

  test("without a known limit it still says what happened", () => {
    expect(ClickhouseReadResult.getTimeLimitMessage()).toBe(
      "This query took too long and was stopped before it finished. Try a shorter time range or more specific filters.",
    );
  });
});

describe("ClickhouseReadResult.toReadError", () => {
  test("a ClickHouse stop at the time limit becomes a 504 QueryTimeoutException", () => {
    const error: unknown = ClickhouseReadResult.toReadError(
      new ClickHouseError({
        message: TIMEOUT_TEXT_26,
        code: "159",
        type: "TIMEOUT_EXCEEDED",
      }),
      { timeLimitInSeconds: 45 },
    );

    expectStoppedAtLimit(error, LIMIT_MESSAGE_45);
    expect((error as QueryTimeoutException).code).toBe(
      ExceptionCode.QueryTimeoutException,
    );
  });

  /*
   * A capacity limit, not a defect: the span of a slow search used to
   * record a SyntaxError, which the platform treats as a code fault.
   */
  test("is classed Infrastructure, never a code fault", () => {
    const error: unknown = ClickhouseReadResult.toReadError(
      new ClickHouseError({
        message: TIMEOUT_TEXT_26,
        code: "159",
        type: "TIMEOUT_EXCEEDED",
      }),
    );

    expect(declaredErrorClass(error)?.errorClass).toBe(
      ErrorClass.Infrastructure,
    );
  });

  test("TOO_SLOW, the server giving up up front, is the same answer", () => {
    expectStoppedAtLimit(
      ClickhouseReadResult.toReadError(
        new ClickHouseError({
          message: "Estimated query execution time is too long",
          code: "160",
          type: "TOO_SLOW",
        }),
        { timeLimitInSeconds: 45 },
      ),
      LIMIT_MESSAGE_45,
    );
  });

  test("a QueryTimeoutException passes through as it is", () => {
    const already: QueryTimeoutException = new QueryTimeoutException(
      "Counting every matching span took longer than 45 seconds.",
    );

    expect(ClickhouseReadResult.toReadError(already)).toBe(already);
  });

  /*
   * #12798: with ClickHouse stopped, a Logs page's reads answered 500
   * "Server Error", which nothing tries again. A ClickHouse that does not
   * answer is a 503 with Retry-After, in words a project member may read.
   */
  test("a ClickHouse that does not answer becomes a 503 with Retry-After, naming no datastore", () => {
    const refused: Error & { code?: string } = new Error(
      "connect ECONNREFUSED 10.0.0.9:8123",
    );
    refused.code = "ECONNREFUSED";
    const unknownHost: Error & { code?: string } = new Error(
      "getaddrinfo ENOTFOUND clickhouse",
    );
    unknownHost.code = "ENOTFOUND";
    // Node tries each address of the host: an AggregateError of each failure.
    const everyAddress: Error = Object.assign(new Error(""), {
      errors: [
        refused,
        Object.assign(new Error("connect ECONNREFUSED ::1:8123"), {
          code: "ECONNREFUSED",
        }),
      ],
    });
    const causedBy: Error = Object.assign(new Error("fetch failed"), {
      cause: refused,
    });

    for (const error of [refused, unknownHost, everyAddress, causedBy]) {
      const answer: unknown = ClickhouseReadResult.toReadError(error);

      expect(answer).toBeInstanceOf(ServiceUnavailableException);
      expect((answer as ServiceUnavailableException).code).toBe(
        ExceptionCode.ServiceUnavailableException,
      );
      expect((answer as ServiceUnavailableException).retryAfterSeconds).toBe(
        CLICKHOUSE_AWAY_RETRY_AFTER_SECONDS,
      );
      expect((answer as ServiceUnavailableException).message).toBe(
        CLICKHOUSE_AWAY_MESSAGE,
      );
      expect(CLICKHOUSE_AWAY_MESSAGE).not.toMatch(/clickhouse/i);
    }
  });

  test("a connection that failed for another reason is left as it was", () => {
    const tls: Error & { code?: string } = new Error("certificate has expired");
    tls.code = "CERT_HAS_EXPIRED";

    expect(ClickhouseReadResult.toReadError(tls)).toBe(tls);
  });

  test("any other error is left exactly as it was", () => {
    const syntax: ClickHouseError = new ClickHouseError({
      message: "Syntax error",
      code: "62",
      type: "SYNTAX_ERROR",
    });
    const network: Error = new Error("socket hang up");
    const memory: ClickHouseError = new ClickHouseError({
      message: MEMORY_TEXT_26,
      code: "241",
      type: "MEMORY_LIMIT_EXCEEDED",
    });

    expect(ClickhouseReadResult.toReadError(syntax)).toBe(syntax);
    expect(ClickhouseReadResult.toReadError(network)).toBe(network);
    expect(ClickhouseReadResult.toReadError(memory)).toBe(memory);
  });
});

/*
 * A read ClickHouse refused for its size (issue #12263): over the rows or
 * bytes it may read, or an answer over the rows it may return. Such a
 * refusal reached the API as the raw ClickHouseError, which the error
 * handler answers with a 500 that explains nothing. It is now a
 * QueryTooLargeException: 400, a refusal of what was asked, and a message
 * that says what was too big and what to change.
 */
describe("ClickhouseReadResult.toReadError, a read refused for its size", () => {
  const ROWS_REFUSAL: ClickHouseError = new ClickHouseError({
    message: TOO_MANY_ROWS_TEXT_26,
    code: "158",
    type: "TOO_MANY_ROWS",
  });
  const BYTES_REFUSAL: ClickHouseError = new ClickHouseError({
    message: TOO_MANY_BYTES_TEXT_26,
    code: "307",
    type: "TOO_MANY_BYTES",
  });
  const RESULT_REFUSAL: ClickHouseError = new ClickHouseError({
    message: TOO_MANY_RESULT_ROWS_TEXT_26,
    code: "396",
    type: "TOO_MANY_ROWS_OR_BYTES",
  });
  const INTERACTIVE_LIMITS: ClickhouseReadLimits = {
    maxRowsToRead: 500_000_000,
    maxBytesToRead: 10 * 1024 * 1024 * 1024,
  };

  function expectRefused(
    error: unknown,
    limit: QueryReadLimit,
    message: string,
  ): void {
    expect(error).toBeInstanceOf(QueryTooLargeException);
    expect((error as QueryTooLargeException).code).toBe(400);
    expect((error as QueryTooLargeException).limit).toBe(limit);
    expect((error as QueryTooLargeException).message).toBe(message);
  }

  test("over its rows: a 400 that names the read's row cap and what to try", () => {
    expectRefused(
      ClickhouseReadResult.toReadError(ROWS_REFUSAL, {
        timeLimitInSeconds: 45,
        readLimits: INTERACTIVE_LIMITS,
      }),
      QueryReadLimit.Rows,
      ROWS_MESSAGE_500M,
    );
  });

  test("over its bytes: a 400 that names the read's byte cap", () => {
    expectRefused(
      ClickhouseReadResult.toReadError(BYTES_REFUSAL, {
        readLimits: INTERACTIVE_LIMITS,
      }),
      QueryReadLimit.Bytes,
      BYTES_MESSAGE_10G,
    );
  });

  test("an answer over its rows: a 400 that says to ask for fewer", () => {
    expectRefused(
      ClickhouseReadResult.toReadError(RESULT_REFUSAL, {
        readLimits: INTERACTIVE_LIMITS,
      }),
      QueryReadLimit.Result,
      RESULT_MESSAGE,
    );
  });

  test("without the read's caps it still says what was too big", () => {
    expectRefused(
      ClickhouseReadResult.toReadError(ROWS_REFUSAL),
      QueryReadLimit.Rows,
      "This query would read more rows than one query may read. Try a shorter time range or more specific filters.",
    );
    expectRefused(
      ClickhouseReadResult.toReadError(BYTES_REFUSAL, { readLimits: {} }),
      QueryReadLimit.Bytes,
      "This query would read more data than one query may read. Try a shorter time range or more specific filters.",
    );
  });

  test("is told by its code alone, or its type alone", () => {
    expectRefused(
      ClickhouseReadResult.toReadError({ code: "158" }, {}),
      QueryReadLimit.Rows,
      "This query would read more rows than one query may read. Try a shorter time range or more specific filters.",
    );
    expectRefused(
      ClickhouseReadResult.toReadError(
        { type: "TOO_MANY_BYTES" },
        { readLimits: { maxBytesToRead: 2 * 1024 * 1024 * 1024 } },
      ),
      QueryReadLimit.Bytes,
      `This query would read more than 2${NO_BREAK_SPACE}GiB of data, more than one query may read. Try a shorter time range or more specific filters.`,
    );
  });

  test("is the caller's to change, never a code fault or an outage", () => {
    expect(
      declaredErrorClass(ClickhouseReadResult.toReadError(ROWS_REFUSAL))
        ?.errorClass,
    ).toBe(ErrorClass.UserError);
  });

  test("a QueryTooLargeException passes through as it is", () => {
    const already: QueryTooLargeException = new QueryTooLargeException(
      ROWS_MESSAGE_500M,
      QueryReadLimit.Rows,
    );

    expect(ClickhouseReadResult.toReadError(already)).toBe(already);
  });

  test("getReadLimit tells which bound a refusal ran into, and nothing else is one", () => {
    expect(ClickhouseReadResult.getReadLimit(ROWS_REFUSAL)).toBe(
      QueryReadLimit.Rows,
    );
    expect(ClickhouseReadResult.getReadLimit(BYTES_REFUSAL)).toBe(
      QueryReadLimit.Bytes,
    );
    expect(ClickhouseReadResult.getReadLimit(RESULT_REFUSAL)).toBe(
      QueryReadLimit.Result,
    );
    expect(
      ClickhouseReadResult.getReadLimit(
        new QueryTooLargeException(RESULT_MESSAGE, QueryReadLimit.Result),
      ),
    ).toBe(QueryReadLimit.Result);

    for (const other of [
      new ClickHouseError({
        message: TIMEOUT_TEXT_26,
        code: "159",
        type: "TIMEOUT_EXCEEDED",
      }),
      new ClickHouseError({
        message: MEMORY_TEXT_26,
        code: "241",
        type: "MEMORY_LIMIT_EXCEEDED",
      }),
      new QueryTimeoutException(LIMIT_MESSAGE_45),
      new Error("socket hang up"),
      { code: 158 },
      null,
      undefined,
      "TOO_MANY_ROWS",
    ]) {
      expect(ClickhouseReadResult.getReadLimit(other)).toBeNull();
    }
  });
});

describe("ClickhouseReadResult.getReadLimits", () => {
  test("reads the caps getQuerySettings appends", () => {
    expect(
      ClickhouseReadResult.getReadLimits(
        "SELECT 1 SETTINGS max_execution_time = 45, max_memory_usage = 3221225472, max_bytes_to_read = 10737418240, max_rows_to_read = 500000000, max_result_rows = 100000",
      ),
    ).toEqual({ maxRowsToRead: 500000000, maxBytesToRead: 10737418240 });
  });

  test("falls back to the per-call settings: the operator's floor", () => {
    expect(
      ClickhouseReadResult.getReadLimits("SELECT 1", {
        max_rows_to_read: "888888",
        max_bytes_to_read: "999999",
      }),
    ).toEqual({ maxRowsToRead: 888888, maxBytesToRead: 999999 });
  });

  test("the statement's own clause wins over the per-call settings", () => {
    expect(
      ClickhouseReadResult.getReadLimits(
        "SELECT 1 SETTINGS max_rows_to_read = 1000",
        { max_rows_to_read: "888888", max_bytes_to_read: "999999" },
      ),
    ).toEqual({ maxRowsToRead: 1000, maxBytesToRead: 999999 });
  });

  test("a read without caps has none", () => {
    expect(
      ClickhouseReadResult.getReadLimits(
        "SELECT 1 SETTINGS max_execution_time = 45",
      ),
    ).toEqual({});
    expect(
      ClickhouseReadResult.getReadLimits("SELECT 1", {
        max_rows_to_read: "0",
        max_bytes_to_read: "not a number",
      }),
    ).toEqual({});
  });

  test("leaves the time limit to getTimeLimitInSeconds, which reads it as before", () => {
    const query: string =
      "SELECT 1 SETTINGS max_execution_time = 45, max_rows_to_read = 500000000";

    expect(ClickhouseReadResult.getTimeLimitInSeconds(query)).toBe(45);
    expect(
      ClickhouseReadResult.getTimeLimitInSeconds("SELECT 1", {
        max_execution_time: 30,
      }),
    ).toBe(30);
  });
});

describe("ClickhouseReadResult.getReadLimitMessage", () => {
  test.each([
    [500_000_000, "500 million rows"],
    [2_000_000_000, "2 billion rows"],
    [1_500_000, "1.5 million rows"],
    [1_000_000, "1 million rows"],
    [100_000, "100,000 rows"],
    [999, "999 rows"],
    [1, "1 row"],
  ])("names %d rows as %s", (rows: number, words: string) => {
    expect(
      ClickhouseReadResult.getReadLimitMessage(QueryReadLimit.Rows, {
        maxRowsToRead: rows,
      }),
    ).toBe(
      `This query would read more than ${words}, more than one query may read. Try a shorter time range or more specific filters.`,
    );
  });

  test.each([
    [10 * 1024 * 1024 * 1024, `10${NO_BREAK_SPACE}GiB`],
    [50 * 1024 * 1024 * 1024, `50${NO_BREAK_SPACE}GiB`],
    [1610612736, `1.5${NO_BREAK_SPACE}GiB`],
    [64 * 1024 * 1024, `64${NO_BREAK_SPACE}MiB`],
    [2 * 1024 * 1024 * 1024 * 1024, `2${NO_BREAK_SPACE}TiB`],
    [1024, `1${NO_BREAK_SPACE}KiB`],
    [1000, "1,000 bytes"],
    [1, "1 byte"],
  ])("names %d bytes as %s", (bytes: number, words: string) => {
    expect(
      ClickhouseReadResult.getReadLimitMessage(QueryReadLimit.Bytes, {
        maxBytesToRead: bytes,
      }),
    ).toBe(
      `This query would read more than ${words} of data, more than one query may read. Try a shorter time range or more specific filters.`,
    );
  });

  test("every message is a sentence that says what to change", () => {
    for (const limit of [
      QueryReadLimit.Rows,
      QueryReadLimit.Bytes,
      QueryReadLimit.Result,
    ]) {
      for (const readLimits of [
        undefined,
        { maxRowsToRead: 1, maxBytesToRead: 1 },
      ]) {
        const message: string = ClickhouseReadResult.getReadLimitMessage(
          limit,
          readLimits,
        );

        expect(message).toMatch(/^This query/);
        expect(message).toMatch(
          /shorter time range or more specific filters\.$/,
        );
      }
    }
  });
});

describe("ClickhouseReadResult.parseErrorText", () => {
  test.each([
    ["26.7", TIMEOUT_TEXT_26],
    ["24.8", TIMEOUT_TEXT_24],
  ])("reads %s's timeout message", (_version: string, text: string) => {
    const details: ClickhouseErrorDetails | null =
      ClickhouseReadResult.parseErrorText(text);

    expect(details).toEqual({
      code: "159",
      type: "TIMEOUT_EXCEEDED",
      message: text,
    });
  });

  test("the type is the last all-caps word in parentheses, wherever the message has others", () => {
    expect(ClickhouseReadResult.parseErrorText(MEMORY_TEXT_26)).toEqual({
      code: "241",
      type: "MEMORY_LIMIT_EXCEEDED",
      message: MEMORY_TEXT_26,
    });

    expect(
      ClickhouseReadResult.parseErrorText(
        "Code: 47. DB::Exception: Unknown identifier (IN SCOPE x) (column `X`): while executing (UNKNOWN_IDENTIFIER) (version 26.7.13.12 (official build))",
      ),
    ).toEqual(
      expect.objectContaining({ code: "47", type: "UNKNOWN_IDENTIFIER" }),
    );
  });

  test("reads the error wherever it starts in the text", () => {
    expect(
      ClickhouseReadResult.parseErrorText(`\n${TAG}\n${TIMEOUT_TEXT_26}`),
    ).toEqual(expect.objectContaining({ code: "159" }));
  });

  test.each([
    ["no error at all", "Everything is fine"],
    ["a code with no number", "Code: . DB::Exception: what"],
    ["empty text", ""],
  ])("%s is not one", (_name: string, text: string) => {
    expect(ClickhouseReadResult.parseErrorText(text)).toBeNull();
  });
});

describe("ClickhouseReadResult.readJson", () => {
  test("a whole document is handed back as it is", () => {
    expect(ClickhouseReadResult.readJson(WHOLE_DOCUMENT)).toEqual({
      meta: [{ name: "count", type: "UInt64" }],
      data: [{ count: 42 }],
      rows: 1,
      statistics: { elapsed: 0.01, rows_read: 42, bytes_read: 336 },
    });
  });

  /*
   * 'break' on a grouped or sorted read (a facet, a histogram, a count, a
   * sorted list): 200 with nothing in it. What the issue's "Server Error"
   * was.
   */
  test("an EMPTY answer to a time-limited read is a stop at its limit", () => {
    expectStoppedAtLimit(
      capture(() => {
        return ClickhouseReadResult.readJson("", { timeLimitInSeconds: 45 });
      }),
      LIMIT_MESSAGE_45,
    );

    expectStoppedAtLimit(
      capture(() => {
        return ClickhouseReadResult.readJson("\r\n \n", {
          timeLimitInSeconds: 45,
        });
      }),
      LIMIT_MESSAGE_45,
    );
  });

  // 'break' on a read that was streaming rows: the document cut off mid-row.
  test("a document CUT OFF mid-row is a stop at its limit, never the rows it had", () => {
    expectStoppedAtLimit(
      capture(() => {
        return ClickhouseReadResult.readJson(STREAMED_ROWS, {
          timeLimitInSeconds: 45,
        });
      }),
      LIMIT_MESSAGE_45,
    );
  });

  test("an answer that ended early with no time limit is not called a timeout — and is never a SyntaxError", () => {
    for (const body of ["", STREAMED_ROWS]) {
      const error: unknown = capture(() => {
        return ClickhouseReadResult.readJson(body);
      });

      expect(error).toBeInstanceOf(ServerException);
      expect(error).not.toBeInstanceOf(TimeoutException);
      expect(error).not.toBeInstanceOf(SyntaxError);
      expect((error as ServerException).message).toBe(
        "The database's answer to this query ended before it was complete.",
      );
    }
  });

  // 'throw' after rows were streamed, on 26.x.
  test("rows followed by 26.x's exception block are a stop at the limit, not the rows", () => {
    expectStoppedAtLimit(
      capture(() => {
        return ClickhouseReadResult.readJson(
          STREAMED_ROWS + exceptionBlock(TIMEOUT_TEXT_26),
          { timeLimitInSeconds: 45, exceptionTag: TAG },
        );
      }),
      LIMIT_MESSAGE_45,
    );
  });

  test("the block is read without the tag header too", () => {
    expectStoppedAtLimit(
      capture(() => {
        return ClickhouseReadResult.readJson(
          STREAMED_ROWS + exceptionBlock(TIMEOUT_TEXT_26),
          { timeLimitInSeconds: 45 },
        );
      }),
      LIMIT_MESSAGE_45,
    );
  });

  test("another error in the block is that error, with its code and type", () => {
    const error: unknown = capture(() => {
      return ClickhouseReadResult.readJson(
        STREAMED_ROWS + exceptionBlock(MEMORY_TEXT_26),
        { timeLimitInSeconds: 45, exceptionTag: TAG },
      );
    });

    expect(error).toBeInstanceOf(ClickHouseError);
    expect(error).toEqual(
      expect.objectContaining({
        code: "241",
        type: "MEMORY_LIMIT_EXCEEDED",
        message: MEMORY_TEXT_26,
      }),
    );
  });

  /*
   * A cap on the bytes read is checked as the read goes (#12263), so a
   * refusal can come after rows were sent: it is the refusal, never them.
   */
  test("a refusal for its size in the block is that refusal, with the read's cap", () => {
    const error: unknown = capture(() => {
      return ClickhouseReadResult.readJson(
        STREAMED_ROWS + exceptionBlock(TOO_MANY_BYTES_TEXT_26),
        {
          timeLimitInSeconds: 45,
          exceptionTag: TAG,
          readLimits: { maxBytesToRead: 10 * 1024 * 1024 * 1024 },
        },
      );
    });

    expect(error).toBeInstanceOf(QueryTooLargeException);
    expect((error as QueryTooLargeException).limit).toBe(QueryReadLimit.Bytes);
    expect((error as QueryTooLargeException).message).toBe(BYTES_MESSAGE_10G);
  });

  /*
   * The tag is what tells ClickHouse's block from data: a log line can hold
   * the marker. A body that only looks framed is an answer that ended early.
   */
  test("a block whose tag is not the header's is not taken for ClickHouse's", () => {
    const error: unknown = capture(() => {
      return ClickhouseReadResult.readJson(
        STREAMED_ROWS + exceptionBlock(MEMORY_TEXT_26, "someone-elses-tag"),
        { timeLimitInSeconds: 45, exceptionTag: TAG },
      );
    });

    expectStoppedAtLimit(error, LIMIT_MESSAGE_45);
  });

  test("a log line ending in the marker is data, not an error", () => {
    const loggedMarker: string = `${STREAMED_ROWS},\n\t\t{\n\t\t\t"body": "debug: __exception__`;

    expectStoppedAtLimit(
      capture(() => {
        return ClickhouseReadResult.readJson(loggedMarker, {
          timeLimitInSeconds: 45,
          exceptionTag: TAG,
        });
      }),
      LIMIT_MESSAGE_45,
    );
  });

  /*
   * 'throw' after rows were streamed, on 24.x: the document is finished and
   * parses — with the rows it had and an "exception" member. Read as it
   * was, that is partial rows that look complete.
   */
  test("24.x's whole document with an exception member is the error, never its partial rows", () => {
    const partial: string = JSON.stringify({
      meta: [{ name: "id", type: "String" }],
      data: [{ id: "44337" }, { id: "44347" }],
      rows: 2,
      exception: TIMEOUT_TEXT_24,
    });

    expectStoppedAtLimit(
      capture(() => {
        return ClickhouseReadResult.readJson(partial, {
          timeLimitInSeconds: 45,
        });
      }),
      LIMIT_MESSAGE_45,
    );

    const memory: unknown = capture(() => {
      return ClickhouseReadResult.readJson(
        JSON.stringify({ data: [], exception: MEMORY_TEXT_26 }),
      );
    });

    expect(memory).toEqual(
      expect.objectContaining({ code: "241", type: "MEMORY_LIMIT_EXCEEDED" }),
    );
  });

  test("an exception member that is not ClickHouse's error text still fails the read", () => {
    const error: unknown = capture(() => {
      return ClickhouseReadResult.readJson(
        JSON.stringify({ data: [{ id: "1" }], exception: "Something broke" }),
      );
    });

    expect(error).toBeInstanceOf(ClickHouseError);
    expect((error as ClickHouseError).message).toBe("Something broke");
  });

  test("an empty or non-string exception member is no error", () => {
    expect(
      ClickhouseReadResult.readJson(
        JSON.stringify({ data: [{ id: "1" }], exception: "" }),
      ),
    ).toEqual({ data: [{ id: "1" }], exception: "" });
    expect(ClickhouseReadResult.readJson("[1, 2]")).toEqual([1, 2]);
    expect(ClickhouseReadResult.readJson("null")).toBeNull();
  });

  /*
   * The reader runs on whatever ClickHouse sent, megabytes of rows included,
   * so every step is a scan with indexOf, never a pattern that could go
   * back over the text. Each of these is the worst shape for one step.
   */
  test.each([
    ["a run of open parentheses", "Code: 159. " + "(".repeat(400000)],
    [
      "parenthesised words that are not types",
      "Code: 159. " + "(a)".repeat(140000),
    ],
    ["a huge unclosed type", "Code: 159. (" + "A".repeat(400000)],
    ["markers everywhere", "__exception__\n".repeat(30000)],
    ["a cut-off document", STREAMED_ROWS.repeat(2000)],
  ])("reads %s in linear time", (_name: string, body: string) => {
    const timed: FastestRun<void> = fastestRun({
      run: (): void => {
        capture(() => {
          return ClickhouseReadResult.readJson(body, {
            timeLimitInSeconds: 45,
            exceptionTag: TAG,
          });
        });
        ClickhouseReadResult.parseErrorText(body);
      },
      limitInMs: 2000,
    });

    expect(timed.inMs).toBeLessThan(2000);
  });
});

describe("ClickhouseReadResult.guard", () => {
  interface StandIn {
    query_id: string;
    response_headers: Record<string, string>;
    json: () => Promise<unknown>;
    text: () => Promise<string>;
  }

  function resultSet(
    text: string | Error,
    headers: Record<string, string> = {},
  ): StandIn {
    return {
      query_id: "query-1",
      response_headers: headers,
      json: async (): Promise<unknown> => {
        throw new Error("the guarded json() must not call the original");
      },
      text: async (): Promise<string> => {
        if (text instanceof Error) {
          throw text;
        }

        return text;
      },
    };
  }

  test("hands back the same result set, its json() reading the whole answer", async () => {
    const original: StandIn = resultSet(WHOLE_DOCUMENT);
    const guarded: StandIn = ClickhouseReadResult.guard(original, {
      timeLimitInSeconds: 45,
    });

    expect(guarded).toBe(original);
    expect(guarded.query_id).toBe("query-1");
    expect(await guarded.json()).toEqual(
      expect.objectContaining({ data: [{ count: 42 }] }),
    );
  });

  test("an empty answer rejects with the stop, not a SyntaxError", async () => {
    const guarded: StandIn = ClickhouseReadResult.guard(resultSet(""), {
      timeLimitInSeconds: 45,
    });

    expectStoppedAtLimit(
      await captureAsync(() => {
        return guarded.json();
      }),
      LIMIT_MESSAGE_45,
    );
  });

  test("the exception tag comes from the response headers", async () => {
    const guarded: StandIn = ClickhouseReadResult.guard(
      resultSet(STREAMED_ROWS + exceptionBlock(MEMORY_TEXT_26), {
        "x-clickhouse-exception-tag": TAG,
      }),
      { timeLimitInSeconds: 45 },
    );

    expect(
      await captureAsync(() => {
        return guarded.json();
      }),
    ).toEqual(expect.objectContaining({ code: "241" }));

    // A header naming another tag: the block is not ClickHouse's.
    const mismatched: StandIn = ClickhouseReadResult.guard(
      resultSet(STREAMED_ROWS + exceptionBlock(MEMORY_TEXT_26), {
        "x-clickhouse-exception-tag": "another",
      }),
      { timeLimitInSeconds: 45 },
    );

    expectStoppedAtLimit(
      await captureAsync(() => {
        return mismatched.json();
      }),
      LIMIT_MESSAGE_45,
    );
  });

  test("a body that could not be read is rethrown as what it was", async () => {
    const aborted: Error = new Error("aborted");

    expect(
      await captureAsync(() => {
        return ClickhouseReadResult.guard(resultSet(aborted)).json();
      }),
    ).toBe(aborted);

    expectStoppedAtLimit(
      await captureAsync(() => {
        return ClickhouseReadResult.guard(
          resultSet(
            new ClickHouseError({
              message: TIMEOUT_TEXT_26,
              code: "159",
              type: "TIMEOUT_EXCEEDED",
            }),
          ),
          { timeLimitInSeconds: 45 },
        ).json();
      }),
      LIMIT_MESSAGE_45,
    );
  });

  describe("a stand-in with json() and no text() (a test double)", () => {
    test("its document passes through", async () => {
      const guarded: { json: () => Promise<unknown> } =
        ClickhouseReadResult.guard({
          json: async (): Promise<unknown> => {
            return { data: [{ id: "1" }] };
          },
        });

      expect(await guarded.json()).toEqual({ data: [{ id: "1" }] });
    });

    test("a SyntaxError from it is the stop it stands for", async () => {
      const guarded: { json: () => Promise<unknown> } =
        ClickhouseReadResult.guard(
          {
            json: async (): Promise<unknown> => {
              return JSON.parse("");
            },
          },
          { timeLimitInSeconds: 45 },
        );

      expectStoppedAtLimit(
        await captureAsync(() => {
          return guarded.json();
        }),
        LIMIT_MESSAGE_45,
      );
    });

    test("an exception member in its document still fails the read", async () => {
      const guarded: { json: () => Promise<unknown> } =
        ClickhouseReadResult.guard(
          {
            json: async (): Promise<unknown> => {
              return { data: [{ id: "1" }], exception: TIMEOUT_TEXT_24 };
            },
          },
          { timeLimitInSeconds: 45 },
        );

      expectStoppedAtLimit(
        await captureAsync(() => {
          return guarded.json();
        }),
        LIMIT_MESSAGE_45,
      );
    });

    test("any other failure is rethrown, a stop mapped", async () => {
      const failing: Error = new Error("connection reset");

      expect(
        await captureAsync(() => {
          return ClickhouseReadResult.guard({
            json: async (): Promise<unknown> => {
              throw failing;
            },
          }).json();
        }),
      ).toBe(failing);

      expectStoppedAtLimit(
        await captureAsync(() => {
          return ClickhouseReadResult.guard(
            {
              json: async (): Promise<unknown> => {
                throw new ClickHouseError({
                  message: TIMEOUT_TEXT_26,
                  code: "159",
                  type: "TIMEOUT_EXCEEDED",
                });
              },
            },
            { timeLimitInSeconds: 45 },
          ).json();
        }),
        LIMIT_MESSAGE_45,
      );
    });
  });

  test("leaves anything that is not a result set alone", () => {
    expect(ClickhouseReadResult.guard(null)).toBeNull();
    expect(ClickhouseReadResult.guard(undefined)).toBeUndefined();

    const noJson: { query_id: string } = { query_id: "x" };
    expect(ClickhouseReadResult.guard(noJson)).toBe(noJson);
  });
});
