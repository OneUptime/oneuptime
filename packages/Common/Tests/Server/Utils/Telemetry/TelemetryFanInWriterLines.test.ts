import {
  FanInInsertError,
  FanInInsertTarget,
  FanInSubmitResult,
  FanInWriterOptions,
  TelemetryFanInWriter,
  TransientInsertError,
  isRowDataError,
} from "../../../../Server/Utils/Telemetry/TelemetryFanInWriter";
import JsonEachRowBody, {
  JsonEachRowLines,
} from "../../../../Server/Utils/AnalyticsDatabase/JsonEachRowBody";
import TelemetryInsertBackpressure from "../../../../Server/Utils/Telemetry/TelemetryInsertBackpressure";
import { JSONObject } from "../../../../Types/JSON";
import { ClickHouseError, type ClickHouseSettings } from "@clickhouse/client";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * ---------------------------------------------------------------------------
 * ROWS HANDED OVER AS THE LINES A WORKER WROTE (#12220).
 *
 * The telemetry-writer tier takes a worker's rows as NDJSON - the JSONEachRow
 * lines the worker would have sent ClickHouse - and hands them to its fan-in
 * writer as they came (submitLines). Here: they are inserted as they came,
 * beside other submissions' rows written as lines, in the order submitted;
 * parsed only for a target or transport that takes rows alone; and counted
 * as rows and bytes as rows are.
 *
 * And ClickHouse refuses a whole insert for one row it cannot read, so a
 * merged insert it refuses for one is inserted again a submission at a
 * time: only the submission carrying the row fails.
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
  kind: "rows" | "lines";
  body: Buffer;
  chunks: Array<Buffer>;
  rowCount: number;
  dedupToken: string | undefined;
  clickhouseSettings: ClickHouseSettings | undefined;
};

// A table that records each insert's body, as ClickHouse would get it.
function recordingTarget(data?: {
  takesLines?: boolean;
  tableName?: string;
  refuse?: ((body: Buffer, attempt: number) => Error | null) | undefined;
  onInsert?: (() => Promise<void>) | undefined;
}): { target: FanInInsertTarget; inserts: Array<Insert> } {
  const inserts: Array<Insert> = [];

  const record: (
    kind: "rows" | "lines",
    chunks: Array<Buffer>,
    rowCount: number,
    options?: InsertOptions,
  ) => Promise<void> = async (
    kind: "rows" | "lines",
    chunks: Array<Buffer>,
    rowCount: number,
    options?: InsertOptions,
  ): Promise<void> => {
    const body: Buffer = Buffer.concat(chunks);

    inserts.push({
      kind,
      body,
      chunks,
      rowCount,
      dedupToken: options?.dedupToken,
      clickhouseSettings: options?.clickhouseSettings,
    });

    if (data?.onInsert) {
      await data.onInsert();
    }

    const refusal: Error | null = data?.refuse
      ? data.refuse(body, inserts.length)
      : null;

    if (refusal) {
      throw refusal;
    }
  };

  const target: FanInInsertTarget = {
    model: { tableName: data?.tableName ?? "LogTable" },
    insertJsonRows: async (
      rows: Array<JSONObject>,
      options?: InsertOptions,
    ): Promise<void> => {
      await record("rows", JsonEachRowBody.encode(rows), rows.length, options);
    },
    ...(data?.takesLines === false
      ? {}
      : {
          insertJsonEachRowLines: async (
            lines: JsonEachRowLines,
            options?: InsertOptions,
          ): Promise<void> => {
            await record("lines", lines.chunks, lines.rowCount, options);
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

function linesOf(rows: Array<JSONObject>): JsonEachRowLines {
  return JsonEachRowBody.toLines(rows);
}

function bodyOf(rows: Array<JSONObject>): Buffer {
  return Buffer.concat(JsonEachRowBody.encode(rows));
}

function chError(code: string, message?: string): ClickHouseError {
  return new ClickHouseError({
    message: message ?? `simulated ClickHouse error with code ${code}`,
    code,
    type: "SIMULATED",
  });
}

// What ClickHouse answers an insert holding a line it cannot parse.
function refusePoison(body: Buffer): Error | null {
  return body.includes('"poison"')
    ? chError(
        "27",
        "Cannot parse input: expected '\"' before: 'poison': (at row 2)",
      )
    : null;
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

describe("TelemetryFanInWriter.submitLines (#12220)", () => {
  test("the lines are inserted as they came: the same Buffers, nothing parsed or copied", async () => {
    const writer: TelemetryFanInWriter = makeWriter();
    const { target, inserts } = recordingTarget();
    const lines: JsonEachRowLines = linesOf(rowsOf(0, 3));
    const parseSpy: jest.SpyInstance = jest.spyOn(JSON, "parse");
    const stringifySpy: jest.SpyInstance = jest.spyOn(JSON, "stringify");

    try {
      const result: FanInSubmitResult = await writer.submitLines(
        target,
        lines,
        { dedupToken: "worker-0:LogTable:0", coalesce: true },
      );

      expect(writer.getStats().bufferedRows).toBe(3);
      expect(writer.getStats().pendingRows).toBe(3);

      await writer.flushAll();
      await expect(result.flushed).resolves.toBeUndefined();

      expect(parseSpy).not.toHaveBeenCalled();
      expect(stringifySpy).not.toHaveBeenCalled();
    } finally {
      parseSpy.mockRestore();
      stringifySpy.mockRestore();
    }

    expect(inserts).toHaveLength(1);
    expect(inserts[0]!.kind).toBe("lines");
    expect(inserts[0]!.rowCount).toBe(3);
    expect(inserts[0]!.chunks).toHaveLength(lines.chunks.length);
    inserts[0]!.chunks.forEach((chunk: Buffer, index: number) => {
      expect(chunk).toBe(lines.chunks[index]);
    });
    // A lone submission keeps its own token, as submit's does.
    expect(inserts[0]!.dedupToken).toBe("worker-0:LogTable:0");
    expect(inserts[0]!.clickhouseSettings).toEqual({ async_insert: 1 });
    expect(writer.getStats()).toEqual({
      bufferedRows: 0,
      pendingRows: 0,
      activeInserts: 0,
    });
  });

  test("no lines: nothing buffered, nothing inserted", async () => {
    const writer: TelemetryFanInWriter = makeWriter();
    const { target, inserts } = recordingTarget();

    const result: FanInSubmitResult = await writer.submitLines(
      target,
      linesOf([]),
    );

    await expect(result.flushed).resolves.toBeUndefined();
    await writer.flushAll();
    expect(inserts).toHaveLength(0);
    expect(writer.getStats().pendingRows).toBe(0);
  });

  test("rows and lines merged in one insert are the lines of every row, in the order submitted", async () => {
    const writer: TelemetryFanInWriter = makeWriter();
    const { target, inserts } = recordingTarget();
    const results: Array<FanInSubmitResult> = [];

    results.push(
      await writer.submit(target, rowsOf(0), {
        dedupToken: "w0",
        coalesce: true,
      }),
    );
    results.push(
      await writer.submitLines(target, linesOf(rowsOf(1, 3)), {
        dedupToken: "w1",
        coalesce: true,
      }),
    );
    results.push(
      await writer.submit(target, rowsOf(2, 1), {
        dedupToken: "w2",
        coalesce: true,
      }),
    );
    results.push(
      await writer.submitLines(target, linesOf(rowsOf(3)), {
        dedupToken: "w3",
        coalesce: true,
      }),
    );

    await writer.flushAll();
    for (const result of results) {
      await expect(result.flushed).resolves.toBeUndefined();
    }

    expect(inserts).toHaveLength(1);
    expect(inserts[0]!.kind).toBe("lines");
    expect(inserts[0]!.rowCount).toBe(8);
    expect(inserts[0]!.dedupToken).toMatch(/^fanin:LogTable:/);
    expect(
      inserts[0]!.body.equals(
        bodyOf([...rowsOf(0), ...rowsOf(1, 3), ...rowsOf(2, 1), ...rowsOf(3)]),
      ),
    ).toBe(true);
  });

  test("a batch of rows alone is inserted as rows, as ever, by a target that takes lines too", async () => {
    const writer: TelemetryFanInWriter = makeWriter();
    const { target, inserts } = recordingTarget();

    const a: FanInSubmitResult = await writer.submit(target, rowsOf(0));
    const b: FanInSubmitResult = await writer.submit(target, rowsOf(1));
    await writer.flushAll();
    await a.flushed;
    await b.flushed;

    expect(inserts).toHaveLength(1);
    expect(inserts[0]!.kind).toBe("rows");
    expect(inserts[0]!.body.equals(bodyOf([...rowsOf(0), ...rowsOf(1)]))).toBe(
      true,
    );
  });

  test("a target that takes rows alone gets the lines' rows, parsed: the same bytes", async () => {
    const writer: TelemetryFanInWriter = makeWriter();
    const { target, inserts } = recordingTarget({ takesLines: false });

    const a: FanInSubmitResult = await writer.submitLines(
      target,
      linesOf(rowsOf(0)),
      { dedupToken: "w0", coalesce: true },
    );
    const b: FanInSubmitResult = await writer.submit(target, rowsOf(1), {
      dedupToken: "w1",
      coalesce: true,
    });
    await writer.flushAll();
    await a.flushed;
    await b.flushed;

    expect(inserts).toHaveLength(1);
    expect(inserts[0]!.kind).toBe("rows");
    expect(inserts[0]!.body.equals(bodyOf([...rowsOf(0), ...rowsOf(1)]))).toBe(
      true,
    );
  });

  test("a transport gets the lines' rows, parsed, and each submission's count", async () => {
    const writer: TelemetryFanInWriter = makeWriter();
    const { target, inserts } = recordingTarget();
    const sent: Array<{ rows: Array<JSONObject>; counts: unknown }> = [];

    writer.setInsertTransport(
      async (
        _target: FanInInsertTarget,
        rows: Array<JSONObject>,
        options: { submissionRowCounts?: Array<number> | undefined },
      ): Promise<void> => {
        sent.push({ rows, counts: options.submissionRowCounts });
      },
    );

    const a: FanInSubmitResult = await writer.submitLines(
      target,
      linesOf(rowsOf(0, 3)),
    );
    const b: FanInSubmitResult = await writer.submit(target, rowsOf(1));
    await writer.flushAll();
    await a.flushed;
    await b.flushed;

    expect(inserts).toHaveLength(0);
    expect(sent).toHaveLength(1);
    expect(sent[0]!.counts).toEqual([3, 2]);
    expect(
      Buffer.concat(JsonEachRowBody.encode(sent[0]!.rows)).equals(
        bodyOf([...rowsOf(0, 3), ...rowsOf(1)]),
      ),
    ).toBe(true);
  });

  test("the lines' bytes are counted as they are, against the pod's byte limits", async () => {
    const writer: TelemetryFanInWriter = makeWriter({
      maxPendingBytes: 10 * 1024 * 1024,
    });
    const { target } = recordingTarget();
    const lines: JsonEachRowLines = linesOf(rowsOf(0, 5));

    const result: FanInSubmitResult = await writer.submitLines(target, lines);

    expect(writer.getPendingBytes()).toBe(lines.byteLength);
    await writer.flushAll();
    await result.flushed;
    expect(writer.getPendingBytes()).toBe(0);
  });

  test("a merged batch is cut at maxBatchRows between submissions, the lines' rows counted as rows", async () => {
    const writer: TelemetryFanInWriter = makeWriter({ maxBatchRows: 4 });
    const { target, inserts } = recordingTarget();

    const results: Array<FanInSubmitResult> = [
      await writer.submitLines(target, linesOf(rowsOf(0, 3)), {
        dedupToken: "w0",
        coalesce: true,
      }),
      await writer.submitLines(target, linesOf(rowsOf(1, 3)), {
        dedupToken: "w1",
        coalesce: true,
      }),
    ];
    await writer.flushAll();
    for (const result of results) {
      await result.flushed;
    }

    expect(
      inserts.map((insert: Insert) => {
        return insert.rowCount;
      }),
    ).toEqual([3, 3]);
  });

  test("a retry inserts the same lines again", async () => {
    const writer: TelemetryFanInWriter = makeWriter();
    const { target, inserts } = recordingTarget({
      refuse: (_body: Buffer, attempt: number): Error | null => {
        return attempt === 1 ? chError("202") : null;
      },
    });
    const lines: JsonEachRowLines = linesOf(rowsOf(0, 3));

    const result: FanInSubmitResult = await writer.submitLines(target, lines);
    await writer.flushAll();
    await expect(result.flushed).resolves.toBeUndefined();

    expect(inserts).toHaveLength(2);
    expect(inserts[1]!.body.equals(inserts[0]!.body)).toBe(true);
    expect(inserts[1]!.dedupToken).toBe(inserts[0]!.dedupToken);
  });
});

describe("a merged insert ClickHouse refuses for a row it cannot read (#12220)", () => {
  test("is inserted again a submission at a time: only the submission with the row fails", async () => {
    const writer: TelemetryFanInWriter = makeWriter();
    const { target, inserts } = recordingTarget({ refuse: refusePoison });
    const poisoned: Array<JSONObject> = [
      { worker: 1, seq: 0 },
      { worker: 1, seq: 1, poison: "poison" },
    ];

    const good0: FanInSubmitResult = await writer.submitLines(
      target,
      linesOf(rowsOf(0)),
      { dedupToken: "w0", coalesce: true },
    );
    const bad: FanInSubmitResult = await writer.submitLines(
      target,
      linesOf(poisoned),
      { dedupToken: "w1", coalesce: true },
    );
    const good2: FanInSubmitResult = await writer.submit(target, rowsOf(2), {
      dedupToken: "w2",
      coalesce: true,
    });
    const badRejection: Promise<Error> = captureRejection(bad.flushed);

    await writer.flushAll();

    await expect(good0.flushed).resolves.toBeUndefined();
    await expect(good2.flushed).resolves.toBeUndefined();
    const error: Error = await badRejection;
    expect(error).toBeInstanceOf(FanInInsertError);
    expect(
      ((error as FanInInsertError).causeError as ClickHouseError).code,
    ).toBe("27");

    expect(
      inserts.map((insert: Insert) => {
        return [insert.kind, insert.rowCount, insert.dedupToken];
      }),
    ).toEqual([
      ["lines", 6, expect.stringMatching(/^fanin:LogTable:/)],
      ["lines", 2, "w0"],
      ["lines", 2, "w1"],
      ["rows", 2, "w2"],
    ]);
    expect(inserts[1]!.body.equals(bodyOf(rowsOf(0)))).toBe(true);
    expect(inserts[2]!.body.equals(bodyOf(poisoned))).toBe(true);
    expect(inserts[3]!.body.equals(bodyOf(rowsOf(2)))).toBe(true);

    expect(writer.getStats()).toEqual({
      bufferedRows: 0,
      pendingRows: 0,
      activeInserts: 0,
    });
  });

  test("untokened submissions are inserted on their own under the group's token, numbered", async () => {
    const writer: TelemetryFanInWriter = makeWriter();
    const { target, inserts } = recordingTarget({ refuse: refusePoison });

    const a: FanInSubmitResult = await writer.submit(target, [
      { poison: "poison" },
    ]);
    const b: FanInSubmitResult = await writer.submit(target, rowsOf(1));
    const aRejection: Promise<Error> = captureRejection(a.flushed);

    await writer.flushAll();

    await aRejection;
    await expect(b.flushed).resolves.toBeUndefined();

    const groupToken: string = inserts[0]!.dedupToken!;
    expect(groupToken).toMatch(/^fanin:LogTable:/);
    expect(
      inserts.map((insert: Insert) => {
        return insert.dedupToken;
      }),
    ).toEqual([groupToken, `${groupToken}#0`, `${groupToken}#1`]);
  });

  test("a submission refused for its rows on its own fails at once, as before: no second insert", async () => {
    const writer: TelemetryFanInWriter = makeWriter();
    const { target, inserts } = recordingTarget({ refuse: refusePoison });

    const bad: FanInSubmitResult = await writer.submitLines(
      target,
      linesOf([{ poison: "poison" }]),
      { dedupToken: "w1", coalesce: true },
    );
    const rejection: Promise<Error> = captureRejection(bad.flushed);
    await writer.flushAll();

    expect(await rejection).toBeInstanceOf(FanInInsertError);
    expect(inserts).toHaveLength(1);
  });

  test("a refusal that is not about the rows fails the whole merged insert, as before", async () => {
    const writer: TelemetryFanInWriter = makeWriter();
    const { target, inserts } = recordingTarget({
      refuse: (): Error => {
        return chError("60", "Table default.LogTable does not exist.");
      },
    });

    const a: FanInSubmitResult = await writer.submitLines(
      target,
      linesOf(rowsOf(0)),
      { dedupToken: "w0", coalesce: true },
    );
    const b: FanInSubmitResult = await writer.submit(target, rowsOf(1), {
      dedupToken: "w1",
      coalesce: true,
    });
    const rejections: Array<Promise<Error>> = [
      captureRejection(a.flushed),
      captureRejection(b.flushed),
    ];
    await writer.flushAll();

    for (const rejection of rejections) {
      expect(await rejection).toBeInstanceOf(FanInInsertError);
    }
    expect(inserts).toHaveLength(1);
  });

  test("a refusal ClickHouse may take back is retried whole, never split", async () => {
    const writer: TelemetryFanInWriter = makeWriter();
    const { target, inserts } = recordingTarget({
      refuse: (_body: Buffer, attempt: number): Error | null => {
        return attempt <= 2 ? new TransientInsertError("overloaded") : null;
      },
    });

    const a: FanInSubmitResult = await writer.submitLines(
      target,
      linesOf(rowsOf(0)),
      { dedupToken: "w0", coalesce: true },
    );
    const b: FanInSubmitResult = await writer.submitLines(
      target,
      linesOf(rowsOf(1)),
      { dedupToken: "w1", coalesce: true },
    );
    await writer.flushAll();
    await a.flushed;
    await b.flushed;

    expect(
      inserts.map((insert: Insert) => {
        return insert.rowCount;
      }),
    ).toEqual([4, 4, 4]);
  });

  test("the submissions are inserted one after another, under the one insert slot", async () => {
    const writer: TelemetryFanInWriter = makeWriter({
      maxConcurrentInserts: 1,
    });
    let active: number = 0;
    let maxActive: number = 0;
    const { target, inserts } = recordingTarget({
      refuse: refusePoison,
      onInsert: async (): Promise<void> => {
        active++;
        maxActive = Math.max(maxActive, active);
        await new Promise<void>((resolve: () => void) => {
          setTimeout(resolve, 2);
        });
        active--;
      },
    });
    const other: { target: FanInInsertTarget; inserts: Array<Insert> } =
      recordingTarget({
        tableName: "SpanTable",
        onInsert: async (): Promise<void> => {
          active++;
          maxActive = Math.max(maxActive, active);
          await new Promise<void>((resolve: () => void) => {
            setTimeout(resolve, 2);
          });
          active--;
        },
      });

    const results: Array<FanInSubmitResult> = [
      await writer.submitLines(target, linesOf([{ poison: "poison" }]), {
        dedupToken: "w0",
        coalesce: true,
      }),
      await writer.submitLines(target, linesOf(rowsOf(1)), {
        dedupToken: "w1",
        coalesce: true,
      }),
      await writer.submitLines(target, linesOf(rowsOf(2)), {
        dedupToken: "w2",
        coalesce: true,
      }),
      await writer.submit(other.target, rowsOf(3), { due: true }),
    ];
    const rejection: Promise<Error> = captureRejection(results[0]!.flushed);

    await writer.flushAll();
    await rejection;
    for (const result of results.slice(1)) {
      await result.flushed;
    }

    expect(inserts).toHaveLength(4);
    expect(other.inserts).toHaveLength(1);
    expect(maxActive).toBe(1);
    expect(writer.getStats().activeInserts).toBe(0);
  });

  test("a held merged insert, then refused for a row, is no longer held while its submissions go on their own", async () => {
    const clock: { nowMs: number } = { nowMs: 1_000_000 };
    const writer: TelemetryFanInWriter = makeWriter({
      retryMaxAttempts: 2,
      holdMaxMs: 60 * 60 * 1000,
      holdRetryMaxDelayMs: 60_000,
      now: (): number => {
        return clock.nowMs;
      },
      sleep: async (ms: number): Promise<void> => {
        clock.nowMs += ms;
      },
    });
    const heldCounts: Array<Record<string, number>> = [];
    const { target, inserts } = recordingTarget({
      refuse: (body: Buffer, attempt: number): Error | null => {
        heldCounts.push(writer.getHeldInsertCounts());
        // Overloaded three times - held after two - then the row is read.
        return attempt <= 3 ? chError("202") : refusePoison(body);
      },
    });

    const bad: FanInSubmitResult = await writer.submit(
      target,
      [{ poison: "poison" }],
      { mayBeHeld: true },
    );
    const good: FanInSubmitResult = await writer.submit(target, rowsOf(1), {
      mayBeHeld: true,
    });
    const rejection: Promise<Error> = captureRejection(bad.flushed);

    await writer.flushAll();

    expect(await rejection).toBeInstanceOf(FanInInsertError);
    await expect(good.flushed).resolves.toBeUndefined();

    // Held on the third try and the fourth; not while inserted on their own.
    expect(heldCounts).toEqual([
      {},
      {},
      { LogTable: 1 },
      { LogTable: 1 },
      {},
      {},
    ]);
    expect(
      inserts.map((insert: Insert) => {
        return insert.rowCount;
      }),
    ).toEqual([3, 3, 3, 3, 1, 2]);
    expect(writer.getHeldInsertCounts()).toEqual({});
  });
});

describe("isRowDataError (#12220)", () => {
  test("ClickHouse's codes for rows it cannot read, and none other", () => {
    for (const code of ["6", "27", "53", "72", "117", "349", "691"]) {
      expect(isRowDataError(chError(code))).toBe(true);
    }

    // Overload, a table that is not there, too many parts - not the rows'.
    for (const code of ["202", "60", "252", "241", "999", ""]) {
      expect(isRowDataError(chError(code))).toBe(false);
    }
  });

  test("read off a duplicated client's error too, and never off what is not an error", () => {
    expect(isRowDataError(Object.assign(new Error("x"), { code: "27" }))).toBe(
      true,
    );
    expect(isRowDataError(Object.assign(new Error("x"), { code: 27 }))).toBe(
      false,
    );
    expect(isRowDataError({ code: "27" })).toBe(false);
    expect(isRowDataError("27")).toBe(false);
    expect(isRowDataError(null)).toBe(false);
    expect(isRowDataError(new TransientInsertError("27"))).toBe(false);
    expect(isRowDataError(new Error("Cannot parse input"))).toBe(false);
  });
});
