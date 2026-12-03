import {
  FanInInsertError,
  FanInInsertTarget,
  FanInSubmitResult,
  FanInWriterOptions,
  TelemetryFanInWriter,
} from "../../../../Server/Utils/Telemetry/TelemetryFanInWriter";
import JsonEachRowBody, {
  JsonEachRowLines,
} from "../../../../Server/Utils/AnalyticsDatabase/JsonEachRowBody";
import JsonCompactEachRowBody, {
  JsonCompactEachRowLines,
} from "../../../../Server/Utils/AnalyticsDatabase/JsonCompactEachRowBody";
import TelemetryInsertBackpressure from "../../../../Server/Utils/Telemetry/TelemetryInsertBackpressure";
import { JSONObject, JSONValue } from "../../../../Types/JSON";
import { ClickHouseError, type ClickHouseSettings } from "@clickhouse/client";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * ---------------------------------------------------------------------------
 * ROWS HANDED OVER WITH THEIR COLUMNS NAMED ONCE (#12225).
 *
 * A worker posts its rows to the telemetry-writer tier as
 * JSONCompactEachRowWithNames: a line naming the columns, then each row as
 * an array of values. The writer hands the rows to its fan-in writer as they
 * came (submitLines). Here they are inserted as they came, under their names
 * line. They are merged with the rows of other posts under the same names
 * line, and never with others: a body has one names line. A target or
 * transport that takes only rows gets them parsed. Their bytes are counted
 * as they are. And a merged insert ClickHouse refuses for one row is
 * inserted again a submission at a time, as for JSONEachRow lines.
 * ---------------------------------------------------------------------------
 */

jest.mock("../../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

type InsertOptions = {
  dedupToken?: string | undefined;
  clickhouseSettings?: ClickHouseSettings | undefined;
};

type Insert = {
  kind: "rows" | "lines" | "compact";
  body: Buffer;
  chunks: Array<Buffer>;
  rows: Array<JSONObject> | null;
  rowCount: number;
  dedupToken: string | undefined;
};

// A table that records each insert's body, as ClickHouse would get it.
function recordingTarget(data?: {
  takesCompactLines?: boolean;
  refuse?: ((body: Buffer, attempt: number) => Error | null) | undefined;
}): { target: FanInInsertTarget; inserts: Array<Insert> } {
  const inserts: Array<Insert> = [];

  const record: (
    insert: Omit<Insert, "body" | "dedupToken">,
    options?: InsertOptions,
  ) => Promise<void> = async (
    insert: Omit<Insert, "body" | "dedupToken">,
    options?: InsertOptions,
  ): Promise<void> => {
    const body: Buffer = Buffer.concat(insert.chunks);

    inserts.push({ ...insert, body, dedupToken: options?.dedupToken });

    const refusal: Error | null = data?.refuse
      ? data.refuse(body, inserts.length)
      : null;

    if (refusal) {
      throw refusal;
    }
  };

  const target: FanInInsertTarget = {
    model: { tableName: "LogTable" },
    insertJsonRows: async (
      rows: Array<JSONObject>,
      options?: InsertOptions,
    ): Promise<void> => {
      await record(
        {
          kind: "rows",
          chunks: JsonEachRowBody.encode(rows),
          rows: rows,
          rowCount: rows.length,
        },
        options,
      );
    },
    insertJsonEachRowLines: async (
      lines: JsonEachRowLines,
      options?: InsertOptions,
    ): Promise<void> => {
      await record(
        {
          kind: "lines",
          chunks: lines.chunks,
          rows: null,
          rowCount: lines.rowCount,
        },
        options,
      );
    },
    ...(data?.takesCompactLines === false
      ? {}
      : {
          insertJsonCompactLines: async (
            lines: JsonCompactEachRowLines,
            options?: InsertOptions,
          ): Promise<void> => {
            await record(
              {
                kind: "compact",
                chunks: [lines.names, ...lines.chunks],
                rows: null,
                rowCount: lines.rowCount,
              },
              options,
            );
          },
        }),
  };

  return { target, inserts };
}

function makeWriter(
  overrides?: Partial<FanInWriterOptions>,
): TelemetryFanInWriter {
  return new TelemetryFanInWriter({
    maxBatchRows: 1000,
    maxWaitMs: 60_000,
    maxConcurrentInserts: 4,
    maxPendingRows: 10_000,
    retryMaxAttempts: 3,
    retryBaseDelayMs: 1,
    retryMaxDelayMs: 2,
    sleep: async (): Promise<void> => {
      // no-op backoff
    },
    isShuttingDown: (): boolean => {
      return false;
    },
    whenShuttingDown: (): Promise<void> => {
      return new Promise<void>(() => {
        // never
      });
    },
    ...overrides,
  });
}

// One release's names for the table, and another's with a column more.
const NAMES: Array<string> = ["worker", "seq", "body", "attributes", "spare"];
const NEWER_NAMES: Array<string> = [...NAMES, "addedLater"];

function rowsOf(worker: number, count: number = 2): Array<JSONObject> {
  const rows: Array<JSONObject> = [];

  for (let i: number = 0; i < count; i++) {
    rows.push({
      worker,
      seq: i,
      body: ["naïve café", "日本語 🚀", 'quote " \\ \n', "\ud800 lone"][
        (worker + i) % 4
      ]!,
      attributes: { 10: "ten", 2: "two", ratio: 0.1 + 0.2 },
    });
  }

  return rows;
}

function compactOf(
  rows: Array<JSONObject>,
  names: Array<string> = NAMES,
): JsonCompactEachRowLines {
  return JsonCompactEachRowBody.encodeUnderNames(rows, names, () => {
    return true;
  })!;
}

// The body ClickHouse gets for the rows under the names: names, then rows.
function compactBodyOf(
  rows: Array<JSONObject>,
  names: Array<string> = NAMES,
): Buffer {
  const lines: JsonCompactEachRowLines = compactOf(rows, names);
  return Buffer.concat([lines.names, ...lines.chunks]);
}

// A row as the compact insert stores it: a null in each column it lacks.
function withNulls(
  row: JSONObject,
  names: Array<string> = NAMES,
): Record<string, JSONValue | null> {
  const parsed: JSONObject = JSON.parse(JSON.stringify(row)) as JSONObject;
  return Object.fromEntries(
    names.map((name: string) => {
      return [name, parsed[name] ?? null];
    }),
  );
}

function chError(code: string, message?: string): ClickHouseError {
  return new ClickHouseError({
    message: message ?? `simulated ClickHouse error with code ${code}`,
    code,
    type: "SIMULATED",
  });
}

function captureRejection(promise: Promise<void>): Promise<Error> {
  return promise.then(
    () => {
      throw new Error("Expected the promise to reject, but it resolved.");
    },
    (err: Error) => {
      return err;
    },
  );
}

let backpressureRecord: jest.SpyInstance;

beforeEach(() => {
  backpressureRecord = jest
    .spyOn(TelemetryInsertBackpressure, "record")
    .mockImplementation(() => {
      return undefined;
    });
});

afterEach(() => {
  backpressureRecord.mockRestore();
});

describe("TelemetryFanInWriter.submitLines with compact lines (#12225)", () => {
  test("the lines go to ClickHouse as they came, under their names line: the same Buffers, nothing parsed or written", async () => {
    const writer: TelemetryFanInWriter = makeWriter();
    const { target, inserts } = recordingTarget();
    const lines: JsonCompactEachRowLines = compactOf(rowsOf(0, 3));
    const parseSpy: jest.SpyInstance = jest.spyOn(JSON, "parse");
    const stringifySpy: jest.SpyInstance = jest.spyOn(JSON, "stringify");

    try {
      const result: FanInSubmitResult = await writer.submitLines(
        target,
        lines,
        { dedupToken: "worker-0:LogTable:0", coalesce: true },
      );

      expect(writer.getStats().bufferedRows).toBe(3);

      await writer.flushAll();
      await expect(result.flushed).resolves.toBeUndefined();

      expect(parseSpy).not.toHaveBeenCalled();
      expect(stringifySpy).not.toHaveBeenCalled();
    } finally {
      parseSpy.mockRestore();
      stringifySpy.mockRestore();
    }

    expect(inserts).toHaveLength(1);
    expect(inserts[0]!.kind).toBe("compact");
    expect(inserts[0]!.rowCount).toBe(3);
    expect(inserts[0]!.chunks[0]).toBe(lines.names);
    inserts[0]!.chunks.slice(1).forEach((chunk: Buffer, index: number) => {
      expect(chunk).toBe(lines.chunks[index]);
    });
    expect(inserts[0]!.dedupToken).toBe("worker-0:LogTable:0");
    expect(writer.getStats()).toEqual({
      bufferedRows: 0,
      pendingRows: 0,
      activeInserts: 0,
    });
  });

  test("posts under the same names line merge into one insert: one names line, every row, in the order submitted", async () => {
    const writer: TelemetryFanInWriter = makeWriter();
    const { target, inserts } = recordingTarget();
    const results: Array<FanInSubmitResult> = [];

    for (const worker of [0, 1, 2]) {
      results.push(
        await writer.submitLines(
          target,
          compactOf(rowsOf(worker, worker + 1)),
          {
            dedupToken: `w${worker}`,
            coalesce: true,
          },
        ),
      );
    }

    await writer.flushAll();
    for (const result of results) {
      await expect(result.flushed).resolves.toBeUndefined();
    }

    expect(inserts).toHaveLength(1);
    expect(inserts[0]!.kind).toBe("compact");
    expect(inserts[0]!.rowCount).toBe(6);
    expect(inserts[0]!.dedupToken).toMatch(/^fanin:LogTable:/);
    expect(
      inserts[0]!.body.equals(
        compactBodyOf([...rowsOf(0, 1), ...rowsOf(1, 2), ...rowsOf(2, 3)]),
      ),
    ).toBe(true);
  });

  test("other names lines, JSONEachRow lines and rows each go in inserts of their own, every submission acked", async () => {
    const writer: TelemetryFanInWriter = makeWriter();
    const { target, inserts } = recordingTarget();
    const results: Array<FanInSubmitResult> = [
      await writer.submitLines(target, compactOf(rowsOf(0)), {
        dedupToken: "w0",
        coalesce: true,
      }),
      await writer.submitLines(target, JsonEachRowBody.toLines(rowsOf(1)), {
        dedupToken: "w1",
        coalesce: true,
      }),
      await writer.submitLines(target, compactOf(rowsOf(2), NEWER_NAMES), {
        dedupToken: "w2",
        coalesce: true,
      }),
      await writer.submit(target, rowsOf(3), {
        dedupToken: "w3",
        coalesce: true,
      }),
      await writer.submitLines(target, compactOf(rowsOf(4)), {
        dedupToken: "w4",
        coalesce: true,
      }),
    ];

    await writer.flushAll();
    for (const result of results) {
      await expect(result.flushed).resolves.toBeUndefined();
    }

    expect(
      inserts.map((insert: Insert) => {
        return [insert.kind, insert.rowCount];
      }),
    ).toEqual([
      ["compact", 4],
      ["lines", 4],
      ["compact", 2],
    ]);
    expect(
      inserts[0]!.body.equals(compactBodyOf([...rowsOf(0), ...rowsOf(4)])),
    ).toBe(true);
    expect(
      inserts[1]!.body.equals(
        Buffer.concat(JsonEachRowBody.encode([...rowsOf(1), ...rowsOf(3)])),
      ),
    ).toBe(true);
    expect(inserts[2]!.body.equals(compactBodyOf(rowsOf(2), NEWER_NAMES))).toBe(
      true,
    );
  });

  test("untokened submissions are grouped by their names line too", async () => {
    const writer: TelemetryFanInWriter = makeWriter();
    const { target, inserts } = recordingTarget();
    const results: Array<FanInSubmitResult> = [
      await writer.submitLines(target, compactOf(rowsOf(0))),
      await writer.submit(target, rowsOf(1)),
      await writer.submitLines(target, compactOf(rowsOf(2), NEWER_NAMES)),
      await writer.submitLines(target, compactOf(rowsOf(3))),
    ];

    await writer.flushAll();
    for (const result of results) {
      await expect(result.flushed).resolves.toBeUndefined();
    }

    expect(
      inserts.map((insert: Insert) => {
        return [insert.kind, insert.rowCount];
      }),
    ).toEqual([
      ["compact", 4],
      ["rows", 2],
      ["compact", 2],
    ]);
    expect(
      inserts[0]!.body.equals(compactBodyOf([...rowsOf(0), ...rowsOf(3)])),
    ).toBe(true);
  });

  test("a target that takes no compact lines gets their rows, parsed, a null where a row has no value", async () => {
    const writer: TelemetryFanInWriter = makeWriter();
    const { target, inserts } = recordingTarget({ takesCompactLines: false });

    const result: FanInSubmitResult = await writer.submitLines(
      target,
      compactOf(rowsOf(0, 3)),
      { dedupToken: "w0", coalesce: true },
    );
    await writer.flushAll();
    await result.flushed;

    expect(inserts).toHaveLength(1);
    expect(inserts[0]!.kind).toBe("rows");
    expect(inserts[0]!.rows).toEqual(
      rowsOf(0, 3).map((row: JSONObject) => {
        return withNulls(row);
      }),
    );
  });

  test("a transport gets compact lines' rows, parsed, in a group of their own", async () => {
    const writer: TelemetryFanInWriter = makeWriter();
    const { target, inserts } = recordingTarget();
    const sent: Array<Array<JSONObject>> = [];

    writer.setInsertTransport(
      async (
        _target: FanInInsertTarget,
        rows: Array<JSONObject>,
      ): Promise<void> => {
        sent.push(rows);
      },
    );

    const a: FanInSubmitResult = await writer.submitLines(
      target,
      compactOf(rowsOf(0)),
    );
    const b: FanInSubmitResult = await writer.submit(target, rowsOf(1));
    await writer.flushAll();
    await a.flushed;
    await b.flushed;

    expect(inserts).toHaveLength(0);
    expect(sent).toEqual([
      [
        ...rowsOf(0).map((row: JSONObject) => {
          return withNulls(row);
        }),
      ],
      rowsOf(1),
    ]);
  });

  test("the names line and the rows are counted against the pod's byte limits", async () => {
    const writer: TelemetryFanInWriter = makeWriter({
      maxPendingBytes: 10 * 1024 * 1024,
    });
    const { target } = recordingTarget();
    const lines: JsonCompactEachRowLines = compactOf(rowsOf(0, 5));

    const result: FanInSubmitResult = await writer.submitLines(target, lines);

    expect(writer.getPendingBytes()).toBe(
      lines.names.byteLength + lines.byteLength,
    );
    await writer.flushAll();
    await result.flushed;
    expect(writer.getPendingBytes()).toBe(0);
  });

  test("a retry inserts the same lines again, under the same names line", async () => {
    const writer: TelemetryFanInWriter = makeWriter();
    const { target, inserts } = recordingTarget({
      refuse: (_body: Buffer, attempt: number): Error | null => {
        return attempt === 1 ? chError("202") : null;
      },
    });

    const result: FanInSubmitResult = await writer.submitLines(
      target,
      compactOf(rowsOf(0, 3)),
    );
    await writer.flushAll();
    await expect(result.flushed).resolves.toBeUndefined();

    expect(inserts).toHaveLength(2);
    expect(inserts[1]!.body.equals(inserts[0]!.body)).toBe(true);
    expect(inserts[1]!.dedupToken).toBe(inserts[0]!.dedupToken);
  });

  test("a merged insert ClickHouse refuses for a row it cannot read goes again a submission at a time: only that one fails", async () => {
    const writer: TelemetryFanInWriter = makeWriter();
    const { target, inserts } = recordingTarget({
      refuse: (body: Buffer): Error | null => {
        return body.includes('"poison"')
          ? chError("27", "Cannot parse input: expected ']' (at row 2)")
          : null;
      },
    });
    const poisoned: Array<JSONObject> = [
      { worker: 1, seq: 0 },
      { worker: 1, seq: 1, body: "poison" },
    ];

    const good0: FanInSubmitResult = await writer.submitLines(
      target,
      compactOf(rowsOf(0)),
      { dedupToken: "w0", coalesce: true },
    );
    const bad: FanInSubmitResult = await writer.submitLines(
      target,
      compactOf(poisoned),
      { dedupToken: "w1", coalesce: true },
    );
    const good2: FanInSubmitResult = await writer.submitLines(
      target,
      compactOf(rowsOf(2)),
      { dedupToken: "w2", coalesce: true },
    );
    const badRejection: Promise<Error> = captureRejection(bad.flushed);

    await writer.flushAll();

    await expect(good0.flushed).resolves.toBeUndefined();
    await expect(good2.flushed).resolves.toBeUndefined();
    expect(await badRejection).toBeInstanceOf(FanInInsertError);

    expect(
      inserts.map((insert: Insert) => {
        return [insert.kind, insert.rowCount, insert.dedupToken];
      }),
    ).toEqual([
      ["compact", 6, expect.stringMatching(/^fanin:LogTable:/)],
      ["compact", 2, "w0"],
      ["compact", 2, "w1"],
      ["compact", 2, "w2"],
    ]);
    // Each alone under the names line.
    expect(inserts[1]!.body.equals(compactBodyOf(rowsOf(0)))).toBe(true);
    expect(inserts[2]!.body.equals(compactBodyOf(poisoned))).toBe(true);
    expect(inserts[3]!.body.equals(compactBodyOf(rowsOf(2)))).toBe(true);
  });
});
