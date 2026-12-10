import ClickhouseReadResult, {
  ClickhouseRowsRead,
  ROWS_FORMAT,
} from "../../../../Server/Utils/AnalyticsDatabase/ClickhouseReadResult";
import EventLoop, { EventLoopBudget } from "../../../../Server/Utils/EventLoop";
import QueryTimeoutException from "../../../../Types/Exception/QueryTimeoutException";
import QueryTooLargeException from "../../../../Types/Exception/QueryTooLargeException";
import ServerException from "../../../../Types/Exception/ServerException";
import ServiceUnavailableException from "../../../../Types/Exception/ServiceUnavailableException";
import { JSONObject } from "../../../../Types/JSON";
import { SeededRandom, seededRandom } from "../../../Helpers/SeededRandom";
import { ClickHouseError } from "@clickhouse/client";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { Readable } from "stream";
import zlib from "zlib";

/*
 * READING A CLICKHOUSE ANSWER ROW BY ROW, AS IT ARRIVES (issue #10316).
 *
 * A grouped Metrics read is a row per series and bucket: 40,000 rows and
 * 10 MB of JSON a read for the #10108 fleet, read whole as text and parsed
 * in one JSON.parse that held the event loop for 50 to 75 ms. readRows reads
 * the answer as JSONCompactEachRowWithNames, a line at a time as its bytes
 * arrive, and hands the event loop back between rows. These tests pin that
 * it reads exactly what readJson reads of the same answer in FORMAT JSON -
 * on large answers and on the small ones that go wrong (empty, one row,
 * cut anywhere, inside a character too) - that every way ClickHouse 24.8
 * and 26.7 end an answer early is the error readJson makes of it, and that
 * it hands the event loop back. The answers' shapes - the names line on an
 * empty answer, the 26.x block, the 24.x error row - were captured from real
 * servers of both versions.
 */

const LIMIT_MESSAGE_45: string =
  "This query took longer than 45 seconds and was stopped before it finished. Try a shorter time range or more specific filters.";

const INCOMPLETE_MESSAGE: string =
  "The database's answer to this query ended before it was complete.";

const TIMEOUT_TEXT_26: string =
  "Code: 159. DB::Exception: Timeout exceeded: elapsed 1061.890 ms, maximum: 1000 ms. (TIMEOUT_EXCEEDED) (version 26.7.13.12 (official build))";

const TIMEOUT_TEXT_24: string =
  "Code: 159. DB::Exception: Timeout exceeded: elapsed 1.000686372 seconds, maximum: 1. (TIMEOUT_EXCEEDED) (version 24.8.14.39 (official build))";

const MEMORY_TEXT_26: string =
  "Code: 241. DB::Exception: (total) memory limit exceeded: would use 3.00 GiB (attempt to allocate chunk of 4.00 MiB), maximum: 3.00 GiB. (MEMORY_LIMIT_EXCEEDED) (version 26.7.13.12 (official build))";

const THROW_IF_TEXT_24: string =
  "Code: 395. DB::Exception: boom after rows: while executing 'FUNCTION throwIf(equals(__table1.number, 5000_UInt16) :: 0, 'boom after rows'_String :: 2) -> throwIf(equals(__table1.number, 5000_UInt16), 'boom after rows'_String) UInt8 : 3'. (FUNCTION_THROW_IF_VALUE_IS_NON_ZERO) (version 24.8.14.39 (official build))";

const THROW_IF_TEXT_26: string =
  "Code: 395. DB::Exception: boom after rows é→😀: while executing 'FUNCTION throwIf(equals(__table1.number, 50000_UInt16) :: 0, 'boom after rows'_String :: 2)'. (FUNCTION_THROW_IF_VALUE_IS_NON_ZERO) (version 26.7.38.18 (official build))";

const TOO_MANY_ROWS_TEXT_26: string =
  "Code: 158. DB::Exception: Limit for rows to read exceeded: 1000001 rows read, maximum: 1000000. (TOO_MANY_ROWS) (version 26.7.38.18 (official build))";

function abortedConnectionError(): Error {
  return Object.assign(new Error("aborted"), { code: "ECONNRESET" });
}

/*
 * A Node Readable that mimics http.IncomingMessage when ClickHouse 26.x
 * closes TCP right after writing its trailing __exception__ block (#11983):
 * `initial` is read first; once `abort()` is called (e.g. during an event
 * loop hand-back), `buffered` is pushed into the stream's internal buffer
 * and the stream is immediately destroyed with `failure` before the async
 * iterator pulls the next chunk.
 */
function abortingReadable(
  initial: Array<Buffer | string>,
  buffered: Array<Buffer | string>,
  failure: Error = abortedConnectionError(),
): { stream: Readable; abort: () => void } {
  const stream: Readable = new Readable({
    read(): void {
      // Driven explicitly by pushes below.
    },
  });

  for (const chunk of initial) {
    stream.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk, "utf8"));
  }

  let didAbort: boolean = false;

  return {
    stream,
    abort: (): void => {
      if (didAbort) {
        return;
      }

      didAbort = true;

      for (const chunk of buffered) {
        stream.push(
          Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk, "utf8"),
        );
      }

      stream.destroy(failure);
    },
  };
}

const TAG: string = "ltstoiprrmfwblyw";

/*
 * How 26.x ends a body whose query failed after rows were sent (captured
 * from 26.7.38.18): \r\n between the frame's lines, \n inside the message,
 * then the length of the message and the tag again.
 */
function exceptionBlock(message: string, tag: string = TAG): string {
  return `\r\n__exception__\r\n${tag}\r\n${message}\n${message.length + 1} ${tag}\r\n__exception__\r\n`;
}

const COLUMNS: Array<string> = ["value", "time", "attributes"];

// An answer as JSONCompactEachRowWithNames: the names, then a line a row.
function eachRowAnswer(
  columns: Array<string>,
  rows: Array<Array<unknown>>,
): string {
  return [columns, ...rows]
    .map((line: Array<unknown>): string => {
      return `${JSON.stringify(line)}\n`;
    })
    .join("");
}

// The same answer as FORMAT JSON, as readJson reads it.
function jsonAnswer(
  columns: Array<string>,
  rows: Array<Array<unknown>>,
): string {
  return JSON.stringify({
    meta: columns.map((name: string) => {
      return { name: name, type: "String" };
    }),
    data: rows.map((row: Array<unknown>): JSONObject => {
      const item: JSONObject = {};
      columns.forEach((column: string, index: number) => {
        item[column] = row[index] as JSONObject[string];
      });
      return item;
    }),
    rows: rows.length,
  });
}

// A response body: its chunks, each on a later turn, then maybe a failure.
function bodyOf(
  chunks: Array<Buffer | string | Uint8Array>,
  failure?: Error,
): AsyncIterable<unknown> & { returned: () => boolean } {
  let returned: boolean = false;

  return {
    returned: (): boolean => {
      return returned;
    },
    [Symbol.asyncIterator]: (): AsyncIterator<unknown> => {
      let index: number = 0;

      return {
        next: async (): Promise<IteratorResult<unknown>> => {
          await Promise.resolve();

          if (index < chunks.length) {
            return { done: false, value: chunks[index++] };
          }

          if (failure) {
            throw failure;
          }

          return { done: true, value: undefined };
        },
        return: async (): Promise<IteratorResult<unknown>> => {
          returned = true;
          return { done: true, value: undefined };
        },
      };
    },
  };
}

// The bytes of a text, cut wherever the draws say: inside characters too.
function cutAnywhere(
  text: string,
  random: SeededRandom,
  largestChunk: number,
): Array<Buffer> {
  const bytes: Buffer = Buffer.from(text, "utf8");
  const chunks: Array<Buffer> = [];
  let offset: number = 0;

  while (offset < bytes.length) {
    const size: number = 1 + random(largestChunk);
    chunks.push(bytes.subarray(offset, offset + size));
    offset += size;
  }

  return chunks;
}

async function readAll(
  body: AsyncIterable<unknown>,
  options: Parameters<typeof ClickhouseReadResult.readRows>[2] = {},
): Promise<{ rows: Array<JSONObject>; read: ClickhouseRowsRead }> {
  const rows: Array<JSONObject> = [];
  const read: ClickhouseRowsRead = await ClickhouseReadResult.readRows(
    body,
    (row: JSONObject): void => {
      rows.push(row);
    },
    options,
  );

  return { rows, read };
}

async function failureOf(work: () => Promise<unknown>): Promise<unknown> {
  try {
    await work();
  } catch (error) {
    return error;
  }

  throw new Error("Expected the read to fail, and it succeeded.");
}

// Texts a series' labels hold: every script, escapes and a NUL among them.
const LABEL_TEXTS: Array<string> = [
  "docker-host-0001.prod.fleet.internal",
  "checkout-api-1-0",
  "é→😀\n\t\\",
  "中文服务-東京",
  "خدمة الدفع",
  "שירות",
  "é combining",
  'quote " and backslash \\',
  "nul\u0000inside",
  "",
  "🇩🇪🏳️‍🌈",
  "a".repeat(300),
];

// A grouped read's rows: a value, a minute, the series' labels.
function groupedRows(
  count: number,
  random: SeededRandom,
): Array<Array<unknown>> {
  const rows: Array<Array<unknown>> = [];

  for (let index: number = 0; index < count; index++) {
    const pick: number = random(6);
    const value: unknown =
      pick === 0
        ? null
        : pick === 1
          ? String(index * 1000003)
          : pick === 2
            ? -index / 7
            : pick === 3
              ? 1.5e21
              : index;

    rows.push([
      value,
      `2026-11-17 10:${String(index % 60).padStart(2, "0")}:00.000000000`,
      {
        "resource.host.name": LABEL_TEXTS[random(LABEL_TEXTS.length)]!,
        "resource.container.name": `${LABEL_TEXTS[random(LABEL_TEXTS.length)]!}-${index}`,
      },
    ]);
  }

  return rows;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("ClickhouseReadResult.readRows reads what readJson reads", () => {
  test("40,000 rows of a grouped read, cut into chunks of every size, inside characters too", async () => {
    const random: SeededRandom = seededRandom(10316);
    const rows: Array<Array<unknown>> = groupedRows(40_000, random);
    const expected: Array<JSONObject> = ClickhouseReadResult.readJson<{
      data: Array<JSONObject>;
    }>(jsonAnswer(COLUMNS, rows)).data;

    for (const largestChunk of [1_000, 16_384, 65_536, 2_000_000]) {
      const read: { rows: Array<JSONObject>; read: ClickhouseRowsRead } =
        await readAll(
          bodyOf(
            cutAnywhere(eachRowAnswer(COLUMNS, rows), random, largestChunk),
          ),
        );

      expect(read.read).toEqual({ columns: COLUMNS, rowCount: 40_000 });
      expect(read.rows).toEqual(expected);
    }
  });

  test("a body cut at every byte, and one a byte at a time: the same rows", async () => {
    const rows: Array<Array<unknown>> = [
      [1, "2026-11-17 10:04:00.000000000", { 'k"q': "é→😀\n\t\\" }],
      [null, "2026-11-17 10:05:00.000000000", { 中文: "عربي 🇩🇪" }],
      ["18446744073709551615", "2026-11-17 10:06:00.000000000", {}],
    ];
    const text: string = eachRowAnswer(COLUMNS, rows);
    const bytes: Buffer = Buffer.from(text, "utf8");
    const expected: Array<JSONObject> = ClickhouseReadResult.readJson<{
      data: Array<JSONObject>;
    }>(jsonAnswer(COLUMNS, rows)).data;

    for (let cut: number = 0; cut <= bytes.length; cut++) {
      const read: { rows: Array<JSONObject> } = await readAll(
        bodyOf([bytes.subarray(0, cut), bytes.subarray(cut)]),
      );
      expect(read.rows).toEqual(expected);
    }

    const byteAtATime: Array<Buffer> = [];
    for (let offset: number = 0; offset < bytes.length; offset++) {
      byteAtATime.push(bytes.subarray(offset, offset + 1));
    }

    expect((await readAll(bodyOf(byteAtATime))).rows).toEqual(expected);
  });

  test("chunks as text and as plain byte arrays read the same as Buffers", async () => {
    const rows: Array<Array<unknown>> = groupedRows(50, seededRandom(1));
    const text: string = eachRowAnswer(COLUMNS, rows);
    const bytes: Buffer = Buffer.from(text, "utf8");
    const expected: Array<JSONObject> = (await readAll(bodyOf([bytes]))).rows;

    expect((await readAll(bodyOf([text]))).rows).toEqual(expected);
    expect((await readAll(bodyOf([new Uint8Array(bytes)]))).rows).toEqual(
      expected,
    );
  });

  test("an answer with no rows is its names line, and reads as no rows", async () => {
    // As 24.8 and 26.7 both answer an empty result.
    const read: { rows: Array<JSONObject>; read: ClickhouseRowsRead } =
      await readAll(bodyOf(['["value", "time"]\n']));

    expect(read.rows).toEqual([]);
    expect(read.read).toEqual({ columns: ["value", "time"], rowCount: 0 });
  });

  test("one row", async () => {
    const read: { rows: Array<JSONObject> } = await readAll(
      bodyOf([
        '["value", "time", "attributes"]\n[0.5, "2026-11-17 10:04:00", {"resource.host.name":"h1"}]\n',
      ]),
    );

    expect(read.rows).toEqual([
      {
        value: 0.5,
        time: "2026-11-17 10:04:00",
        attributes: { "resource.host.name": "h1" },
      },
    ]);
  });

  test("a row's values are keyed as FORMAT JSON keys them: a later column of one name wins, and __proto__ is a key", async () => {
    const read: { rows: Array<JSONObject> } = await readAll(
      bodyOf(['["a", "a", "__proto__"]\n[1, 2, {"polluted": true}]\n']),
    );

    const expected: Array<JSONObject> = ClickhouseReadResult.readJson<{
      data: Array<JSONObject>;
    }>('{"data": [{"a": 1, "a": 2, "__proto__": {"polluted": true}}]}').data;

    expect(read.rows).toEqual(expected);
    expect(Object.getPrototypeOf(read.rows[0])).toBe(Object.prototype);
    expect(Object.keys(read.rows[0]!)).toEqual(["a", "__proto__"]);
    expect(({} as { polluted?: boolean }).polluted).toBeUndefined();
  });
});

describe("ClickhouseReadResult.readRows: an answer that ended early is never passed off as whole", () => {
  const incompleteBodies: Array<[string, Array<string>]> = [
    ["an empty body", []],
    ["a body of nothing but a line break", ["\n"]],
    ["names cut off", ['["value", "ti']],
    ["a row cut off", ['["value", "time"]\n[1, "2026-11-17 1']],
    [
      "a whole row without its newline",
      ['["value", "time"]\n[1, "2026-11-17 10:04:00"]'],
    ],
    ["a line that is no JSON", ['["value", "time"]\n[1, "x"]\n{not json\n']],
    ["names that are not a list of texts", ['{"value": 1}\n[1]\n']],
    [
      "a row of the wrong length that is no error",
      ['["value", "time"]\n[1, "2026-11-17 10:04:00", 3]\n'],
    ],
    [
      "the start of an error block with no end",
      ['["value"]\n[1]\n\r\n__exception__\r\n' + TAG + "\r\nCode: 241."],
    ],
  ];

  test.each(incompleteBodies)(
    "%s: the answer is reported as incomplete",
    async (_name: string, chunks: Array<string>) => {
      const error: unknown = await failureOf(() => {
        return readAll(bodyOf(chunks));
      });

      expect(error).toBeInstanceOf(ServerException);
      expect((error as Error).message).toBe(INCOMPLETE_MESSAGE);
    },
  );

  test.each(incompleteBodies)(
    "%s, of a read with a time limit: it was stopped at the limit",
    async (_name: string, chunks: Array<string>) => {
      const error: unknown = await failureOf(() => {
        return readAll(bodyOf(chunks), { timeLimitInSeconds: 45 });
      });

      expect(error).toBeInstanceOf(QueryTimeoutException);
      expect((error as Error).message).toBe(LIMIT_MESSAGE_45);
    },
  );

  test("no rows are handed on past the line that broke", async () => {
    const rows: Array<JSONObject> = [];

    await failureOf(() => {
      return ClickhouseReadResult.readRows(
        bodyOf(['["value"]\n[1]\n[2]\n{broken\n[3]\n']),
        (row: JSONObject): void => {
          rows.push(row);
        },
      );
    });

    expect(rows).toEqual([{ value: 1 }, { value: 2 }]);
  });
});

describe("ClickhouseReadResult.readRows: ClickHouse's error after the rows", () => {
  const rowsSoFar: string = eachRowAnswer(
    ["value", "t"],
    [
      ["0", 0],
      ["1", 0],
    ],
  );

  test("26.x: a stop at the time limit, in its block, is a QueryTimeoutException", async () => {
    const error: unknown = await failureOf(() => {
      return readAll(bodyOf([rowsSoFar + exceptionBlock(TIMEOUT_TEXT_26)]), {
        exceptionTag: TAG,
        timeLimitInSeconds: 45,
      });
    });

    expect(error).toBeInstanceOf(QueryTimeoutException);
    expect((error as Error).message).toBe(LIMIT_MESSAGE_45);
  });

  test("26.x: any other error in its block is a ClickHouseError with its code and type", async () => {
    const error: unknown = await failureOf(() => {
      return readAll(bodyOf([rowsSoFar + exceptionBlock(MEMORY_TEXT_26)]), {
        exceptionTag: TAG,
      });
    });

    expect(error).toBeInstanceOf(ClickHouseError);
    expect((error as ClickHouseError).code).toBe("241");
    expect((error as ClickHouseError).type).toBe("MEMORY_LIMIT_EXCEEDED");
  });

  test("26.x drops the connection right after the block: still its error, not the socket's", async () => {
    // As 26.7.38.18 does: the whole block, then ECONNRESET "aborted".
    const aborted: Error = Object.assign(new Error("aborted"), {
      code: "ECONNRESET",
    });
    const text: string = rowsSoFar + exceptionBlock(MEMORY_TEXT_26);
    const error: unknown = await failureOf(() => {
      return readAll(bodyOf(cutAnywhere(text, seededRandom(26), 40), aborted), {
        exceptionTag: TAG,
      });
    });

    expect(error).toBeInstanceOf(ClickHouseError);
    expect((error as ClickHouseError).code).toBe("241");
  });

  test("a block the X-ClickHouse-Exception-Tag does not frame is not taken for an error", async () => {
    const error: unknown = await failureOf(() => {
      return readAll(
        bodyOf([rowsSoFar + exceptionBlock(MEMORY_TEXT_26, "someothertag")]),
        { exceptionTag: TAG },
      );
    });

    expect(error).toBeInstanceOf(ServerException);
    expect((error as Error).message).toBe(INCOMPLETE_MESSAGE);
  });

  test("24.x: the error row after the rows, a stop at the time limit, is a QueryTimeoutException", async () => {
    const error: unknown = await failureOf(() => {
      return readAll(
        bodyOf([rowsSoFar + `${JSON.stringify([TIMEOUT_TEXT_24])}\n`]),
        { timeLimitInSeconds: 45 },
      );
    });

    expect(error).toBeInstanceOf(QueryTimeoutException);
    expect((error as Error).message).toBe(LIMIT_MESSAGE_45);
  });

  test("24.x: any other error row is a ClickHouseError with its code and type", async () => {
    // As 24.8.14.39 ends the body, even under http_wait_end_of_query.
    const error: unknown = await failureOf(() => {
      return readAll(
        bodyOf([rowsSoFar + `${JSON.stringify([THROW_IF_TEXT_24])}\n`]),
      );
    });

    expect(error).toBeInstanceOf(ClickHouseError);
    expect((error as ClickHouseError).code).toBe("395");
    expect((error as ClickHouseError).type).toBe(
      "FUNCTION_THROW_IF_VALUE_IS_NON_ZERO",
    );
  });

  test('24.x\'s JSONEachRow form, {"exception": ...}, is read the same', async () => {
    const error: unknown = await failureOf(() => {
      return readAll(
        bodyOf([
          rowsSoFar + `${JSON.stringify({ exception: MEMORY_TEXT_26 })}\n`,
        ]),
      );
    });

    expect(error).toBeInstanceOf(ClickHouseError);
    expect((error as ClickHouseError).code).toBe("241");
  });

  test("a body that fails part way with no error of ClickHouse's in it fails as it failed", async () => {
    const aborted: Error = new Error("aborted");
    const error: unknown = await failureOf(() => {
      return readAll(bodyOf([rowsSoFar], aborted));
    });

    expect(error).toBe(aborted);

    const timedOut: ClickHouseError = new ClickHouseError({
      code: "159",
      type: "TIMEOUT_EXCEEDED",
      message: TIMEOUT_TEXT_26,
    });
    const stopped: unknown = await failureOf(() => {
      return readAll(bodyOf([rowsSoFar], timedOut), {
        timeLimitInSeconds: 45,
      });
    });

    expect(stopped).toBeInstanceOf(QueryTimeoutException);
  });
});

describe("ClickhouseReadResult.readRows: 26.x error buffered on a destroyed Readable (#11983)", () => {
  const firstChunk: string = eachRowAnswer(
    ["value", "t"],
    [
      ["0", 0],
      ["1", 0],
    ],
  );
  const bufferedRows: string =
    [JSON.stringify(["2", 0]), JSON.stringify(["3", 0])].join("\n") + "\n";

  test("recovers ClickHouseError when Node destroys IncomingMessage while __exception__ is still buffered", async () => {
    const { stream, abort } = abortingReadable(
      [firstChunk],
      [bufferedRows + exceptionBlock(THROW_IF_TEXT_26)],
    );
    const seen: Array<JSONObject> = [];

    const error: unknown = await failureOf(() => {
      return ClickhouseReadResult.readRows(
        stream,
        (row: JSONObject): void => {
          seen.push(row);

          if (seen.length === 1) {
            // Simulates TCP FIN + res.destroy(aborted) arriving mid-read.
            abort();
          }
        },
        { exceptionTag: TAG },
      );
    });

    expect(error).toBeInstanceOf(ClickHouseError);
    expect((error as ClickHouseError).code).toBe("395");
    expect((error as ClickHouseError).type).toBe(
      "FUNCTION_THROW_IF_VALUE_IS_NON_ZERO",
    );
    // Rows buffered behind the abort are never handed to onRow.
    expect(seen).toEqual([
      { value: "0", t: 0 },
      { value: "1", t: 0 },
    ]);
  });

  test("recovers a __exception__ block split mid-UTF-8 character across partial bytes and Readable buffer", async () => {
    const fullBlock: Buffer = Buffer.from(
      exceptionBlock(THROW_IF_TEXT_26),
      "utf8",
    );
    // Cut right inside the 4-byte emoji "😀" in THROW_IF_TEXT_26.
    const emojiOffset: number = fullBlock.indexOf(Buffer.from("😀", "utf8"));
    const splitAt: number = emojiOffset + 2;

    const { stream, abort } = abortingReadable(
      [
        Buffer.concat([
          Buffer.from(firstChunk, "utf8"),
          fullBlock.subarray(0, splitAt),
        ]),
      ],
      [fullBlock.subarray(splitAt)],
    );

    const error: unknown = await failureOf(() => {
      return ClickhouseReadResult.readRows(
        stream,
        (): void => {
          abort();
        },
        { exceptionTag: TAG },
      );
    });

    expect(error).toBeInstanceOf(ClickHouseError);
    expect((error as ClickHouseError).code).toBe("395");
    expect((error as ClickHouseError).type).toBe(
      "FUNCTION_THROW_IF_VALUE_IS_NON_ZERO",
    );
    expect((error as ClickHouseError).message).toContain("é→😀");
  });

  test("recovers buffered timeout and read-limit blocks as QueryTimeoutException and QueryTooLargeException", async () => {
    const timeoutStream: { stream: Readable; abort: () => void } =
      abortingReadable(
        [firstChunk],
        [bufferedRows + exceptionBlock(TIMEOUT_TEXT_26)],
      );
    const timeoutError: unknown = await failureOf(() => {
      return ClickhouseReadResult.readRows(
        timeoutStream.stream,
        (): void => {
          timeoutStream.abort();
        },
        { exceptionTag: TAG, timeLimitInSeconds: 45 },
      );
    });

    expect(timeoutError).toBeInstanceOf(QueryTimeoutException);
    expect((timeoutError as Error).message).toBe(LIMIT_MESSAGE_45);

    const tooLargeStream: { stream: Readable; abort: () => void } =
      abortingReadable(
        [firstChunk],
        [bufferedRows + exceptionBlock(TOO_MANY_ROWS_TEXT_26)],
      );
    const tooLargeError: unknown = await failureOf(() => {
      return ClickhouseReadResult.readRows(
        tooLargeStream.stream,
        (): void => {
          tooLargeStream.abort();
        },
        { exceptionTag: TAG, readLimits: { maxRowsToRead: 1_000_000 } },
      );
    });

    expect(tooLargeError).toBeInstanceOf(QueryTooLargeException);
  });

  test("ignores a buffered block framed by a different tag and surfaces the socket failure", async () => {
    const { stream, abort } = abortingReadable(
      [firstChunk],
      [bufferedRows + exceptionBlock(THROW_IF_TEXT_26, "wrongtag")],
    );

    const error: unknown = await failureOf(() => {
      return ClickhouseReadResult.readRows(
        stream,
        (): void => {
          abort();
        },
        { exceptionTag: TAG },
      );
    });

    expect(error).toBeInstanceOf(ServiceUnavailableException);
  });

  test("a genuine ECONNRESET with only rows buffered still surfaces as ServiceUnavailableException", async () => {
    const { stream, abort } = abortingReadable([firstChunk], [bufferedRows]);

    const error: unknown = await failureOf(() => {
      return ClickhouseReadResult.readRows(
        stream,
        (): void => {
          abort();
        },
        { exceptionTag: TAG },
      );
    });

    expect(error).toBeInstanceOf(ServiceUnavailableException);
  });

  test("a broken read() during buffer draining never masks the original stream error", async () => {
    const original: Error = new Error("transport broken");
    const brokenBody: AsyncIterable<unknown> & {
      readableLength: number;
      read: () => unknown;
    } = {
      readableLength: 10,
      read: (): unknown => {
        throw new Error("read() exploded");
      },
      [Symbol.asyncIterator]: (): AsyncIterator<unknown> => {
        let called: boolean = false;
        return {
          next: async (): Promise<IteratorResult<unknown>> => {
            if (!called) {
              called = true;
              return { done: false, value: Buffer.from(firstChunk, "utf8") };
            }

            throw original;
          },
        };
      },
    };

    const error: unknown = await failureOf(() => {
      return readAll(brokenBody, { exceptionTag: TAG });
    });

    expect(error).toBe(original);
  });
});

describe("ClickhouseReadResult.readRows: gzip-compressed responses (#11983)", () => {
  const rowsSoFar: string = eachRowAnswer(
    ["value", "t"],
    [
      ["0", 0],
      ["1", 0],
    ],
  );

  function gzipped(text: string): Buffer {
    return zlib.gzipSync(Buffer.from(text, "utf8"));
  }

  function cutBuffer(
    bytes: Buffer,
    random: SeededRandom,
    largestChunk: number,
  ): Array<Buffer> {
    const chunks: Array<Buffer> = [];
    let offset: number = 0;

    while (offset < bytes.length) {
      const size: number = 1 + random(largestChunk);
      chunks.push(bytes.subarray(offset, offset + size));
      offset += size;
    }

    return chunks;
  }

  test("40,000 gzipped rows cut into arbitrary chunks read identically to uncompressed", async () => {
    const random: SeededRandom = seededRandom(11983);
    const rows: Array<Array<unknown>> = groupedRows(40_000, random);
    const text: string = eachRowAnswer(COLUMNS, rows);
    const expected: Array<JSONObject> = (
      await readAll(bodyOf([Buffer.from(text, "utf8")]))
    ).rows;
    const compressed: Buffer = gzipped(text);

    for (const largestChunk of [1_000, 16_384, 65_536]) {
      const read: { rows: Array<JSONObject>; read: ClickhouseRowsRead } =
        await readAll(bodyOf(cutBuffer(compressed, random, largestChunk)), {
          contentEncoding: "gzip",
        });

      expect(read.read).toEqual({ columns: COLUMNS, rowCount: 40_000 });
      expect(read.rows).toEqual(expected);
    }
  });

  test("an empty result (names line only) gzipped reads as no rows with its columns", async () => {
    const read: { rows: Array<JSONObject>; read: ClickhouseRowsRead } =
      await readAll(bodyOf([gzipped('["value", "time"]\n')]), {
        contentEncoding: "gzip",
      });

    expect(read.rows).toEqual([]);
    expect(read.read).toEqual({ columns: ["value", "time"], rowCount: 0 });
  });

  test("handles padded/uppercase gzip and identity, and rejects unsupported encodings after releasing the body", async () => {
    const gz: Buffer = gzipped('["value"]\n[42]\n');

    expect(
      (await readAll(bodyOf([gz]), { contentEncoding: "  GZIP " })).rows,
    ).toEqual([{ value: 42 }]);
    expect(
      (
        await readAll(bodyOf(['["value"]\n[42]\n']), {
          contentEncoding: "identity",
        })
      ).rows,
    ).toEqual([{ value: 42 }]);

    const unsupportedBody: AsyncIterable<unknown> & {
      returned: () => boolean;
    } = bodyOf(['["value"]\n[42]\n']);
    const error: unknown = await failureOf(() => {
      return readAll(unsupportedBody, { contentEncoding: "br" });
    });

    expect((error as Error).message).toBe("Unexpected encoding: br");
    expect(unsupportedBody.returned()).toBe(true);
  });

  test("26.x gzipped __exception__ block followed by ECONNRESET is recovered as ClickHouseError", async () => {
    const text: string = rowsSoFar + exceptionBlock(THROW_IF_TEXT_26);
    const compressed: Buffer = gzipped(text);
    const error: unknown = await failureOf(() => {
      return readAll(
        bodyOf(
          cutBuffer(compressed, seededRandom(11), 32),
          abortedConnectionError(),
        ),
        { exceptionTag: TAG, contentEncoding: "gzip" },
      );
    });

    expect(error).toBeInstanceOf(ClickHouseError);
    expect((error as ClickHouseError).code).toBe("395");
    expect((error as ClickHouseError).type).toBe(
      "FUNCTION_THROW_IF_VALUE_IS_NON_ZERO",
    );
  });

  test("26.x gzipped __exception__ block buffered on a destroyed Readable during event-loop hand-back is recovered", async () => {
    // Large enough that gzip flushes early rows before the final chunks.
    const manyRows: Array<Array<unknown>> = [];
    for (let index: number = 0; index < 8_000; index++) {
      manyRows.push([
        String(index),
        `payload-${index.toString(16).padStart(8, "0")}`,
      ]);
    }
    const text: string =
      eachRowAnswer(["value", "pad"], manyRows) +
      exceptionBlock(THROW_IF_TEXT_26);
    const compressed: Buffer = gzipped(text);
    const splitAt: number = Math.floor(compressed.length * 0.4);

    const { stream, abort } = abortingReadable(
      [compressed.subarray(0, splitAt)],
      [compressed.subarray(splitAt)],
    );

    const seen: Array<JSONObject> = [];
    const error: unknown = await failureOf(() => {
      return ClickhouseReadResult.readRows(
        stream,
        (row: JSONObject): void => {
          seen.push(row);

          if (seen.length === 10) {
            abort();
          }
        },
        { exceptionTag: TAG, contentEncoding: "gzip" },
      );
    });

    expect(error).toBeInstanceOf(ClickHouseError);
    expect((error as ClickHouseError).code).toBe("395");
    expect((error as ClickHouseError).type).toBe(
      "FUNCTION_THROW_IF_VALUE_IS_NON_ZERO",
    );
    // Did not deliver all 8,000 rows after abort fired at row 10.
    expect(seen.length).toBeLessThan(8_000);
  });

  test("26.x gzipped timeout and read-limit blocks become QueryTimeoutException and QueryTooLargeException", async () => {
    const timeoutError: unknown = await failureOf(() => {
      return readAll(
        bodyOf(
          [gzipped(rowsSoFar + exceptionBlock(TIMEOUT_TEXT_26))],
          abortedConnectionError(),
        ),
        {
          exceptionTag: TAG,
          contentEncoding: "gzip",
          timeLimitInSeconds: 45,
        },
      );
    });

    expect(timeoutError).toBeInstanceOf(QueryTimeoutException);
    expect((timeoutError as Error).message).toBe(LIMIT_MESSAGE_45);

    const tooLargeError: unknown = await failureOf(() => {
      return readAll(
        bodyOf(
          [gzipped(rowsSoFar + exceptionBlock(TOO_MANY_ROWS_TEXT_26))],
          abortedConnectionError(),
        ),
        {
          exceptionTag: TAG,
          contentEncoding: "gzip",
          readLimits: { maxRowsToRead: 1_000_000 },
        },
      );
    });

    expect(tooLargeError).toBeInstanceOf(QueryTooLargeException);
  });

  test("24.x gzipped error row is recovered as ClickHouseError", async () => {
    const error: unknown = await failureOf(() => {
      return readAll(
        bodyOf([
          gzipped(rowsSoFar + `${JSON.stringify([THROW_IF_TEXT_24])}\n`),
        ]),
        { contentEncoding: "gzip" },
      );
    });

    expect(error).toBeInstanceOf(ClickHouseError);
    expect((error as ClickHouseError).code).toBe("395");
    expect((error as ClickHouseError).type).toBe(
      "FUNCTION_THROW_IF_VALUE_IS_NON_ZERO",
    );
  });

  test("an empty or truncated gzipped body with clean EOF is reported as incomplete (or QueryTimeoutException under a time limit)", async () => {
    const validGz: Buffer = gzipped(rowsSoFar);
    const truncatedGz: Buffer = validGz.subarray(
      0,
      Math.floor(validGz.length / 2),
    );

    for (const chunks of [[], [truncatedGz]]) {
      const noLimit: unknown = await failureOf(() => {
        return readAll(bodyOf(chunks), { contentEncoding: "gzip" });
      });
      expect(noLimit).toBeInstanceOf(ServerException);
      expect((noLimit as Error).message).toBe(INCOMPLETE_MESSAGE);

      const withLimit: unknown = await failureOf(() => {
        return readAll(bodyOf(chunks), {
          contentEncoding: "gzip",
          timeLimitInSeconds: 45,
        });
      });
      expect(withLimit).toBeInstanceOf(QueryTimeoutException);
      expect((withLimit as Error).message).toBe(LIMIT_MESSAGE_45);
    }
  });

  test("a gzipped body aborted mid-stream by ECONNRESET with no __exception__ surfaces ServiceUnavailableException", async () => {
    const validGz: Buffer = gzipped(rowsSoFar);
    const truncatedGz: Buffer = validGz.subarray(
      0,
      Math.floor(validGz.length / 2),
    );
    const error: unknown = await failureOf(() => {
      return readAll(bodyOf([truncatedGz], abortedConnectionError()), {
        exceptionTag: TAG,
        contentEncoding: "gzip",
      });
    });

    expect(error).toBeInstanceOf(ServiceUnavailableException);
  });

  test("corrupt non-gzip bytes fail with the decompression error and release the underlying body", async () => {
    const junkChunks: Array<Buffer> = Array.from({ length: 32 }, (): Buffer => {
      return Buffer.alloc(4_096, 0x41);
    });
    const body: AsyncIterable<unknown> & { returned: () => boolean } =
      bodyOf(junkChunks);

    const error: unknown = await failureOf(() => {
      return readAll(body, { contentEncoding: "gzip" });
    });

    expect((error as { code?: string }).code).toBe("Z_DATA_ERROR");
    expect(body.returned()).toBe(true);
  });

  test("a row onRow refuses stops a gzipped read early and releases the raw body", async () => {
    const random: SeededRandom = seededRandom(19);
    const manyRows: Array<Array<unknown>> = [];
    for (let index: number = 0; index < 8_000; index++) {
      // High-entropy values so the gzip stream exceeds gunzip's highWaterMark.
      manyRows.push([
        index,
        `${random(1_000_000_000).toString(36)}-${random(1_000_000_000).toString(36)}-${index}`,
      ]);
    }
    const compressed: Buffer = gzipped(
      eachRowAnswer(["value", "label"], manyRows),
    );
    const chunks: Array<Buffer> = cutBuffer(
      compressed,
      seededRandom(23),
      1_024,
    );

    // 1. Custom AsyncIterable
    const customBody: AsyncIterable<unknown> & { returned: () => boolean } =
      bodyOf(chunks);
    const refused: Error = new Error("refused gzip");

    const customError: unknown = await failureOf(() => {
      return ClickhouseReadResult.readRows(
        customBody,
        (row: JSONObject): void => {
          if (row["value"] === 5) {
            throw refused;
          }
        },
        { contentEncoding: "gzip" },
      );
    });

    expect(customError).toBe(refused);
    expect(customBody.returned()).toBe(true);

    // 2. Real Node Readable that stalls after the first few chunks
    const stalledReadable: Readable = new Readable({
      read(): void {
        // Stalls after initial chunks until destroyed.
      },
    });
    stalledReadable.push(chunks[0]!);
    stalledReadable.push(chunks[1]!);
    stalledReadable.push(chunks[2]!);

    const readableError: unknown = await failureOf(() => {
      return ClickhouseReadResult.readRows(
        stalledReadable,
        (row: JSONObject): void => {
          if (row["value"] === 2) {
            throw refused;
          }
        },
        { contentEncoding: "gzip" },
      );
    });

    expect(readableError).toBe(refused);
    expect(stalledReadable.destroyed).toBe(true);
  });

  test("recovers trailing __exception__ even when >256 KiB of rows flush out after abort", async () => {
    const bigRows: Array<Array<unknown>> = [];
    for (let index: number = 0; index < 20_000; index++) {
      bigRows.push([index, `row-payload-${index}-${"x".repeat(20)}`]);
    }
    const text: string =
      eachRowAnswer(["value", "pad"], bigRows) +
      exceptionBlock(THROW_IF_TEXT_26);
    const compressed: Buffer = gzipped(text);

    // Deliver the whole compressed payload in the post-abort buffer so >500 KiB flushes after rawError.
    const { stream, abort } = abortingReadable([], [compressed]);
    abort();

    const error: unknown = await failureOf(() => {
      return readAll(stream, {
        exceptionTag: TAG,
        contentEncoding: "gzip",
      });
    });

    expect(error).toBeInstanceOf(ClickHouseError);
    expect((error as ClickHouseError).code).toBe("395");
    expect((error as ClickHouseError).type).toBe(
      "FUNCTION_THROW_IF_VALUE_IS_NON_ZERO",
    );
  });
});

describe("ClickhouseReadResult.readRows lets the response go when it stops early", () => {
  test("a row onRow refuses stops the read, and the rest of the body is not read", async () => {
    const body: AsyncIterable<unknown> & { returned: () => boolean } = bodyOf([
      '["value"]\n[1]\n',
      "[2]\n",
      "[3]\n",
    ]);
    const refused: Error = new Error("refused");

    const error: unknown = await failureOf(() => {
      return ClickhouseReadResult.readRows(body, (row: JSONObject): void => {
        if (row["value"] === 2) {
          throw refused;
        }
      });
    });

    expect(error).toBe(refused);
    expect(body.returned()).toBe(true);
  });

  test("a body read to its end is not let go a second time", async () => {
    const body: AsyncIterable<unknown> & { returned: () => boolean } = bodyOf([
      '["value"]\n[1]\n',
    ]);

    await readAll(body);

    expect(body.returned()).toBe(false);
  });
});

describe("ClickhouseReadResult.readRows hands the event loop back between rows", () => {
  test("about every 20 ms of work, whatever the chunks: one chunk of 5,000 rows too", async () => {
    let now: number = 0;
    let handBacks: number = 0;

    // Each look at the clock: half a millisecond of work.
    jest.spyOn(EventLoop, "now").mockImplementation((): number => {
      now += 0.5;
      return now;
    });
    jest
      .spyOn(EventLoop, "yieldToEventLoop")
      .mockImplementation(async (): Promise<void> => {
        handBacks++;
      });

    const rows: Array<Array<unknown>> = groupedRows(5_000, seededRandom(5));
    const read: { rows: Array<JSONObject> } = await readAll(
      bodyOf([eachRowAnswer(COLUMNS, rows)]),
    );

    expect(read.rows).toHaveLength(5_000);
    // 5,000 rows at half a millisecond each: some 2.5 s of work.
    expect(handBacks).toBeGreaterThanOrEqual(100);
    expect(handBacks).toBeLessThan(5_000);
  });

  test("hands it to the event loop itself: work queued before the read runs during it", async () => {
    let now: number = 0;

    // A millisecond a look: the budget is spent every twenty rows.
    jest.spyOn(EventLoop, "now").mockImplementation((): number => {
      now += 1;
      return now;
    });

    let ranDuringRead: boolean = false;
    let isReading: boolean = true;

    /*
     * A timer: the event loop's own turn in this environment, which has no
     * setImmediate (EventLoop.yieldToEventLoop turns it with one too).
     */
    setTimeout((): void => {
      ranDuringRead = isReading;
    }, 0);

    await readAll(
      bodyOf([eachRowAnswer(COLUMNS, groupedRows(500, seededRandom(6)))]),
    );
    isReading = false;

    expect(ranDuringRead).toBe(true);
  });

  test("keeps the caller's budget, so a read and the work around it share one clock", async () => {
    const budget: EventLoopBudget = new EventLoopBudget();
    let looks: number = 0;
    let handBacks: number = 0;

    jest.spyOn(budget, "isSpent").mockImplementation((): boolean => {
      looks++;
      return true;
    });
    jest
      .spyOn(budget, "handBack")
      .mockImplementation(async (): Promise<void> => {
        handBacks++;
      });

    await readAll(bodyOf(['["value"]\n[1]\n[2]\n[3]\n']), { budget });

    // Once after each line: the names and three rows.
    expect(looks).toBe(4);
    expect(handBacks).toBe(4);
  });
});

describe("ClickhouseReadResult.withRowsFormat", () => {
  test("asks for the row format after the statement, as the client asks for a format", () => {
    expect(ROWS_FORMAT).toBe("JSONCompactEachRowWithNames");
    expect(ClickhouseReadResult.withRowsFormat("SELECT 1")).toBe(
      "SELECT 1\nFORMAT JSONCompactEachRowWithNames",
    );
    expect(
      ClickhouseReadResult.withRowsFormat(
        "  SELECT value FROM Metric SETTINGS max_execution_time = 45 ;; ; \n",
      ),
    ).toBe(
      "SELECT value FROM Metric SETTINGS max_execution_time = 45\nFORMAT JSONCompactEachRowWithNames",
    );
  });
});
