import {
  FanInInsertError,
  FanInInsertTarget,
  FanInSubmitResult,
  FanInWriterOptions,
  TOO_MANY_PARTITIONS_RETRY_MAX_PARTITIONS,
  TelemetryFanInWriter,
  TransientInsertError,
  isRetryableInsertError,
  isStorageRefusal,
  isTooManyPartitionsError,
} from "../../../../Server/Utils/Telemetry/TelemetryFanInWriter";
import JsonEachRowBody, {
  JsonEachRowLines,
} from "../../../../Server/Utils/AnalyticsDatabase/JsonEachRowBody";
import { InsertLines } from "../../../../Server/Utils/AnalyticsDatabase/JsonCompactEachRowBody";
import AppMetrics from "../../../../Server/Utils/Telemetry/AppMetrics";
import TelemetryInsertBackpressure from "../../../../Server/Utils/Telemetry/TelemetryInsertBackpressure";
import {
  WriterInsertDeps,
  WriterInsertOutcome,
  WriterSubmitOptions,
  handleWriterInsert,
} from "../../../../Server/Utils/Telemetry/TelemetryWriterServer";
import { JSONObject } from "../../../../Types/JSON";
import { ClickHouseError, type ClickHouseSettings } from "@clickhouse/client";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * ---------------------------------------------------------------------------
 * AN INSERT WHOSE ROWS FALL IN TOO MANY PARTITIONS (#12221).
 *
 * ClickHouse writes an insert's rows as a part for each partition - each day
 * of event time - they fall in, and refuses one whose rows fall in more than
 * max_partitions_per_insert_block (100) with TOO_MANY_PARTS. An async insert
 * is checked as the flush it is merged into: one client's back-filled rows
 * fail every insert in that flush. That refusal is about the rows, not the
 * storage, so it is never retried in place or held. The insert is made
 * again at once, synchronously - merged with no other insert - with up to
 * TOO_MANY_PARTITIONS_RETRY_MAX_PARTITIONS; refused so even then, its
 * submissions are inserted one at a time, and only those over the limit
 * fail. Too many active parts - storage pushing back, with the same code -
 * is retried and held as before.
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

const LIFTED: ClickHouseSettings = {
  async_insert: 0,
  max_partitions_per_insert_block: "1000",
};

// What ClickHouse answers an insert whose rows fall in too many partitions.
function tooManyPartitions(limit: number = 100): ClickHouseError {
  return new ClickHouseError({
    message: `Too many partitions for single INSERT block (more than ${limit}). The limit is controlled by 'max_partitions_per_insert_block' setting. Large number of partitions is a common misconception. It will lead to severe negative performance impact, including slow server startup, slow INSERT queries and slow SELECT queries. Recommended total number of partitions for a table is under 1000..10000. Please note, that partitioning is not intended to speed up SELECT queries (ORDER BY key is sufficient to make range queries fast). Partitions are intended for data manipulation (DROP PARTITION, etc).`,
    code: "252",
    type: "TOO_MANY_PARTS",
  });
}

// And an insert into a table whose merges are behind: storage pushing back.
function tooManyParts(): ClickHouseError {
  return new ClickHouseError({
    message:
      "Too many parts (3001 with average size of 12.00 KiB) in table 'oneuptime.LogItemV3 (a1b2c3)'. Merges are processing significantly slower than inserts",
    code: "252",
    type: "TOO_MANY_PARTS",
  });
}

function memoryLimit(): ClickHouseError {
  return new ClickHouseError({
    message: "Memory limit (total) exceeded: would use 9.31 GiB",
    code: "241",
    type: "MEMORY_LIMIT_EXCEEDED",
  });
}

type InsertOptions = {
  dedupToken?: string | undefined;
  clickhouseSettings?: ClickHouseSettings | undefined;
};

type Insert = {
  kind: "rows" | "lines";
  body: string;
  dedupToken: string | undefined;
  clickhouseSettings: ClickHouseSettings | undefined;
  heldAtInsert: Record<string, number>;
};

/*
 * A table that records each insert - its body as ClickHouse would get it,
 * its token and settings, and what the writer held as it was made - and
 * answers it with `refuse`'s error, if any.
 */
function recordingTarget(
  getWriter: () => TelemetryFanInWriter,
  refuse: (insert: Insert, attempt: number) => Error | null,
): { target: FanInInsertTarget; inserts: Array<Insert> } {
  const inserts: Array<Insert> = [];

  const record: (
    kind: "rows" | "lines",
    chunks: Array<Buffer>,
    options?: InsertOptions,
  ) => Promise<void> = async (
    kind: "rows" | "lines",
    chunks: Array<Buffer>,
    options?: InsertOptions,
  ): Promise<void> => {
    const insert: Insert = {
      kind,
      body: Buffer.concat(chunks).toString("utf8"),
      dedupToken: options?.dedupToken,
      clickhouseSettings: options?.clickhouseSettings,
      heldAtInsert: getWriter().getHeldInsertCounts(),
    };

    inserts.push(insert);

    const refusal: Error | null = refuse(insert, inserts.length);

    if (refusal) {
      throw refusal;
    }
  };

  const target: FanInInsertTarget = {
    model: { tableName: "LogItemV3" },
    insertJsonRows: async (
      rows: Array<JSONObject>,
      options?: InsertOptions,
    ): Promise<void> => {
      await record("rows", JsonEachRowBody.encode(rows), options);
    },
    insertJsonEachRowLines: async (
      lines: JsonEachRowLines,
      options?: InsertOptions,
    ): Promise<void> => {
      await record("lines", lines.chunks, options);
    },
  };

  return { target, inserts };
}

// A writer that may hold for an hour, every backoff sleep recorded.
function makeWriter(overrides?: Partial<FanInWriterOptions>): {
  writer: TelemetryFanInWriter;
  sleeps: Array<number>;
} {
  const sleeps: Array<number> = [];
  let nowMs: number = 1_000_000;

  const writer: TelemetryFanInWriter = new TelemetryFanInWriter({
    maxBatchRows: 10_000,
    maxWaitMs: 60_000,
    maxConcurrentInserts: 4,
    maxPendingRows: 100_000,
    retryMaxAttempts: 3,
    retryBaseDelayMs: 250,
    retryMaxDelayMs: 10_000,
    holdMaxMs: 60 * 60 * 1000,
    holdRetryMaxDelayMs: 60_000,
    now: (): number => {
      return nowMs;
    },
    sleep: async (ms: number): Promise<void> => {
      sleeps.push(ms);
      nowMs += ms;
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

  return { writer, sleeps };
}

// `count` log rows, each on its own day from 2025-01-01, from job `job`.
function rowsOverDays(job: string, count: number): Array<JSONObject> {
  const rows: Array<JSONObject> = [];

  for (let day: number = 0; day < count; day++) {
    rows.push({
      job,
      time: new Date(Date.UTC(2025, 0, 1) + day * 86_400_000)
        .toISOString()
        .replace("T", " ")
        .replace("Z", ""),
      body: `${job} line ${day}`,
    });
  }

  return rows;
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
let rowsCounted: jest.Mock;

beforeEach(() => {
  backpressureRecord = jest
    .spyOn(TelemetryInsertBackpressure, "record")
    .mockImplementation(() => {
      return undefined;
    });
  rowsCounted = jest.fn();
  jest
    .spyOn(AppMetrics, "getFanInTooManyPartitionsRowsCounter")
    .mockReturnValue({ add: rowsCounted } as unknown as ReturnType<
      typeof AppMetrics.getFanInTooManyPartitionsRowsCounter
    >);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("isTooManyPartitionsError (#12221)", () => {
  test("ClickHouse's refusal of an insert over too many partitions, and no other with its code", () => {
    expect(isTooManyPartitionsError(tooManyPartitions())).toBe(true);
    expect(isTooManyPartitionsError(tooManyPartitions(1000))).toBe(true);

    // Too many active parts: the same code, storage pushing back.
    expect(isTooManyPartitionsError(tooManyParts())).toBe(false);
    expect(isTooManyPartitionsError(memoryLimit())).toBe(false);
    expect(
      isTooManyPartitionsError(
        new ClickHouseError({
          message: tooManyPartitions().message,
          code: "241",
          type: "MEMORY_LIMIT_EXCEEDED",
        }),
      ),
    ).toBe(false);
  });

  test("read off a duplicated client's error too, never off a writer's answer or what is not an error", () => {
    const duplicated: Error = Object.assign(
      new Error(tooManyPartitions().message),
      { code: "252" },
    );
    expect(isTooManyPartitionsError(duplicated)).toBe(true);

    // The writer tier retries such a refusal itself; its 503 is transient.
    expect(
      isTooManyPartitionsError(
        new TransientInsertError(
          `telemetry-writer insert into LogItemV3 (3 rows) returned status 503: ${tooManyPartitions().message}`,
        ),
      ),
    ).toBe(false);

    expect(isTooManyPartitionsError(null)).toBe(false);
    expect(isTooManyPartitionsError(tooManyPartitions().message)).toBe(false);
    expect(
      isTooManyPartitionsError({
        code: "252",
        message: tooManyPartitions().message,
      }),
    ).toBe(false);
  });

  test("is not storage pushing back: neither retried in place nor a storage refusal, as too many parts still is", () => {
    expect(isRetryableInsertError(tooManyPartitions())).toBe(false);
    expect(
      isStorageRefusal(
        new FanInInsertError({
          tableName: "LogItemV3",
          attempts: 2,
          cause: tooManyPartitions(1000),
        }),
      ),
    ).toBe(false);

    expect(isRetryableInsertError(tooManyParts())).toBe(true);
    expect(
      isStorageRefusal(
        new FanInInsertError({
          tableName: "LogItemV3",
          attempts: 3,
          cause: tooManyParts(),
        }),
      ),
    ).toBe(true);
  });

  test("the limit an insert is retried with is 1000 partitions", () => {
    expect(TOO_MANY_PARTITIONS_RETRY_MAX_PARTITIONS).toBe(1000);
  });
});

describe("an insert ClickHouse refuses for its flush's rows falling in too many partitions (#12221)", () => {
  test("is inserted again at once, synchronously, with up to 1000 partitions, under its token: never retried in place or held", async () => {
    const { writer, sleeps } = makeWriter();
    const { target, inserts } = recordingTarget(
      () => {
        return writer;
      },
      (_insert: Insert, attempt: number): Error | null => {
        return attempt === 1 ? tooManyPartitions() : null;
      },
    );

    const backfill: Array<JSONObject> = rowsOverDays("backfill", 150);
    const today: Array<JSONObject> = rowsOverDays("today", 1);

    const results: Array<FanInSubmitResult> = [
      await writer.submit(target, backfill, { mayBeHeld: true }),
      await writer.submit(target, today, { mayBeHeld: true }),
    ];
    await writer.flushAll();

    for (const result of results) {
      await expect(result.flushed).resolves.toBeUndefined();
    }

    expect(inserts).toHaveLength(2);
    // The insert as ever: async, the two jobs' rows merged.
    expect(inserts[0]!.clickhouseSettings).toEqual({ async_insert: 1 });
    expect(inserts[0]!.body).toBe(
      Buffer.concat(JsonEachRowBody.encode([...backfill, ...today])).toString(
        "utf8",
      ),
    );
    // Again, synchronously, with more partitions: the same rows and token.
    expect(inserts[1]!.clickhouseSettings).toEqual(LIFTED);
    expect(inserts[1]!.body).toBe(inserts[0]!.body);
    expect(inserts[1]!.dedupToken).toBe(inserts[0]!.dedupToken);

    // At once, never held, and no backpressure on the autoscaler.
    expect(sleeps).toEqual([]);
    expect(inserts[1]!.heldAtInsert).toEqual({});
    expect(writer.getHeldInsertCounts()).toEqual({});
    expect(backpressureRecord).not.toHaveBeenCalled();

    // The rows inserted again are counted, by table.
    expect(rowsCounted).toHaveBeenCalledTimes(1);
    expect(rowsCounted).toHaveBeenCalledWith(151, {
      "db.collection.name": "LogItemV3",
    });
  });

  test("rows refused for another client's in the same flush are inserted again the same way", async () => {
    const { writer, sleeps } = makeWriter();
    const { target, inserts } = recordingTarget(
      () => {
        return writer;
      },
      (_insert: Insert, attempt: number): Error | null => {
        // One day of rows: refused for the flush ClickHouse merged them into.
        return attempt === 1 ? tooManyPartitions() : null;
      },
    );

    const result: FanInSubmitResult = await writer.submit(
      target,
      rowsOverDays("today", 1),
      { mayBeHeld: true },
    );
    await writer.flushAll();

    await expect(result.flushed).resolves.toBeUndefined();
    expect(
      inserts.map((insert: Insert): ClickHouseSettings | undefined => {
        return insert.clickhouseSettings;
      }),
    ).toEqual([{ async_insert: 1 }, LIFTED]);
    expect(sleeps).toEqual([]);
  });

  test("refused so again, its submissions are inserted one at a time, and only the one over the limit fails, at once", async () => {
    const { writer, sleeps } = makeWriter();
    const { target, inserts } = recordingTarget(
      () => {
        return writer;
      },
      (insert: Insert): Error | null => {
        if (!insert.body.includes('"job":"backfill"')) {
          return null;
        }

        return insert.clickhouseSettings?.async_insert === 0
          ? tooManyPartitions(1000)
          : tooManyPartitions();
      },
    );

    const before: FanInSubmitResult = await writer.submit(
      target,
      rowsOverDays("before", 2),
      { mayBeHeld: true },
    );
    const backfill: FanInSubmitResult = await writer.submit(
      target,
      rowsOverDays("backfill", 1200),
      { mayBeHeld: true },
    );
    const backfillFailure: Promise<Error> = captureRejection(backfill.flushed);
    const after: FanInSubmitResult = await writer.submit(
      target,
      rowsOverDays("after", 3),
      { mayBeHeld: true },
    );
    await writer.flushAll();

    await expect(before.flushed).resolves.toBeUndefined();
    await expect(after.flushed).resolves.toBeUndefined();

    const failure: Error = await backfillFailure;
    expect(failure).toBeInstanceOf(FanInInsertError);
    expect(
      isTooManyPartitionsError((failure as FanInInsertError).causeError),
    ).toBe(true);
    // A job's queue tells a refusal for its rows from storage pushing back.
    expect(isStorageRefusal(failure)).toBe(false);

    const groupToken: string = inserts[0]!.dedupToken!;
    expect(
      inserts.map(
        (
          insert: Insert,
        ): {
          token: string | undefined;
          settings: ClickHouseSettings | undefined;
        } => {
          return {
            token: insert.dedupToken,
            settings: insert.clickhouseSettings,
          };
        },
      ),
    ).toEqual([
      { token: groupToken, settings: { async_insert: 1 } },
      { token: groupToken, settings: LIFTED },
      { token: `${groupToken}#0`, settings: LIFTED },
      { token: `${groupToken}#1`, settings: LIFTED },
      { token: `${groupToken}#2`, settings: LIFTED },
    ]);
    expect(inserts[2]!.body).toContain('"job":"before"');
    expect(inserts[3]!.body).toContain('"job":"backfill"');
    expect(inserts[4]!.body).toContain('"job":"after"');

    expect(sleeps).toEqual([]);
    expect(writer.getHeldInsertCounts()).toEqual({});
    expect(rowsCounted).toHaveBeenCalledTimes(1);
    expect(rowsCounted).toHaveBeenCalledWith(1205, {
      "db.collection.name": "LogItemV3",
    });
  });

  test("a submission alone refused so twice fails at once: two inserts, no retry in place, no hold", async () => {
    const { writer, sleeps } = makeWriter();
    const { target, inserts } = recordingTarget(
      () => {
        return writer;
      },
      (insert: Insert): Error | null => {
        return insert.clickhouseSettings?.async_insert === 0
          ? tooManyPartitions(1000)
          : tooManyPartitions();
      },
    );

    const result: FanInSubmitResult = await writer.submit(
      target,
      rowsOverDays("backfill", 1200),
      { mayBeHeld: true },
    );
    const failed: Promise<Error> = captureRejection(result.flushed);
    await writer.flushAll();

    const failure: Error = await failed;
    expect(isStorageRefusal(failure)).toBe(false);
    expect(failure.message).toContain("Too many partitions");
    expect(inserts).toHaveLength(2);
    expect(inserts[1]!.clickhouseSettings).toEqual(LIFTED);
    expect(sleeps).toEqual([]);
    expect(writer.getHeldInsertCounts()).toEqual({});
    expect(backpressureRecord).not.toHaveBeenCalled();
  });

  test("the insert made again is retried in place, as any, when storage pushes back on it", async () => {
    const { writer, sleeps } = makeWriter();
    const { target, inserts } = recordingTarget(
      () => {
        return writer;
      },
      (_insert: Insert, attempt: number): Error | null => {
        if (attempt === 1) {
          return tooManyPartitions();
        }

        return attempt === 2 ? memoryLimit() : null;
      },
    );

    const result: FanInSubmitResult = await writer.submit(
      target,
      rowsOverDays("backfill", 150),
      { mayBeHeld: true },
    );
    await writer.flushAll();

    await expect(result.flushed).resolves.toBeUndefined();
    expect(
      inserts.map((insert: Insert): ClickHouseSettings | undefined => {
        return insert.clickhouseSettings;
      }),
    ).toEqual([{ async_insert: 1 }, LIFTED, LIFTED]);
    expect(sleeps).toHaveLength(1);
  });

  test("too many active parts, with the same code, is still retried in place and held, never made synchronous", async () => {
    const { writer, sleeps } = makeWriter();
    const { target, inserts } = recordingTarget(
      () => {
        return writer;
      },
      (_insert: Insert, attempt: number): Error | null => {
        return attempt <= 5 ? tooManyParts() : null;
      },
    );

    const result: FanInSubmitResult = await writer.submit(
      target,
      rowsOverDays("today", 1),
      { mayBeHeld: true },
    );
    await writer.flushAll();

    await expect(result.flushed).resolves.toBeUndefined();
    expect(inserts).toHaveLength(6);
    for (const insert of inserts) {
      expect(insert.clickhouseSettings).toEqual({ async_insert: 1 });
    }
    // Held past its three quick tries.
    expect(inserts[3]!.heldAtInsert).toEqual({ LogItemV3: 1 });
    expect(sleeps).toHaveLength(5);
    expect(rowsCounted).not.toHaveBeenCalled();
  });

  test("a held insert, then refused for too many partitions, is no longer held while it is made again", async () => {
    const { writer } = makeWriter();
    const { target, inserts } = recordingTarget(
      () => {
        return writer;
      },
      (_insert: Insert, attempt: number): Error | null => {
        if (attempt <= 4) {
          return tooManyParts();
        }

        return attempt === 5 ? tooManyPartitions() : null;
      },
    );

    const result: FanInSubmitResult = await writer.submit(
      target,
      rowsOverDays("backfill", 150),
      { mayBeHeld: true },
    );
    await writer.flushAll();

    await expect(result.flushed).resolves.toBeUndefined();
    expect(inserts).toHaveLength(6);
    expect(inserts[4]!.heldAtInsert).toEqual({ LogItemV3: 1 });
    expect(inserts[5]!.clickhouseSettings).toEqual(LIFTED);
    expect(inserts[5]!.heldAtInsert).toEqual({});
    expect(writer.getHeldInsertCounts()).toEqual({});
  });

  test("lines a worker posted are inserted again as they came", async () => {
    const { writer } = makeWriter();
    const { target, inserts } = recordingTarget(
      () => {
        return writer;
      },
      (_insert: Insert, attempt: number): Error | null => {
        return attempt === 1 ? tooManyPartitions() : null;
      },
    );

    const lines: JsonEachRowLines = JsonEachRowBody.toLines(
      rowsOverDays("backfill", 150),
    );
    const result: FanInSubmitResult = await writer.submitLines(target, lines, {
      dedupToken: "worker-1:LogItemV3:0",
      coalesce: true,
    });
    await writer.flushAll();

    await expect(result.flushed).resolves.toBeUndefined();
    expect(inserts).toHaveLength(2);
    expect(inserts[1]!.kind).toBe("lines");
    expect(inserts[1]!.clickhouseSettings).toEqual(LIFTED);
    expect(inserts[1]!.dedupToken).toBe("worker-1:LogItemV3:0");
    expect(inserts[1]!.body).toBe(Buffer.concat(lines.chunks).toString("utf8"));
  });

  test("a group posted to the writer tier is answered as the writer answers it: the writer makes the insert again itself", async () => {
    const posts: Array<ClickHouseSettings | undefined> = [];
    const { writer, sleeps } = makeWriter();
    writer.setInsertTransport(
      async (
        _target: FanInInsertTarget,
        _rows: Array<JSONObject>,
        options: { clickhouseSettings: ClickHouseSettings | undefined },
      ): Promise<void> => {
        posts.push(options.clickhouseSettings);
        throw tooManyPartitions();
      },
    );

    const result: FanInSubmitResult = await writer.submit(
      { model: { tableName: "LogItemV3" }, insertJsonRows: jest.fn() },
      rowsOverDays("backfill", 150),
    );
    const failed: Promise<Error> = captureRejection(result.flushed);
    await writer.flushAll();

    await failed;
    expect(posts).toEqual([undefined]);
    expect(sleeps).toEqual([]);
    expect(rowsCounted).not.toHaveBeenCalled();
  });
});

describe("the telemetry writer's answer to a worker whose rows fall in too many partitions even so (#12221)", () => {
  function depsFailingWith(cause: Error): WriterInsertDeps {
    const fail: () => Promise<FanInSubmitResult> =
      async (): Promise<FanInSubmitResult> => {
        const flushed: Promise<void> = Promise.reject(
          new FanInInsertError({
            tableName: "LogItemV3",
            attempts: 2,
            cause,
          }),
        );
        flushed.catch(() => {
          // read by the handler
        });
        return { flushed };
      };

    return {
      resolveTarget: (): FanInInsertTarget => {
        return { model: { tableName: "LogItemV3" }, insertJsonRows: jest.fn() };
      },
      submit: fail,
      submitLines: fail,
      forwardingEnabled: false,
      waitForAsyncInsert: true,
    };
  }

  const request: JSONObject = {
    tableName: "LogItemV3",
    rows: rowsOverDays("backfill", 3),
    dedupToken: "worker-1:LogItemV3:0",
  };

  test("is 500, final: the worker's retries would be refused the same way", async () => {
    const outcome: WriterInsertOutcome = await handleWriterInsert(
      request,
      depsFailingWith(tooManyPartitions(1000)),
    );

    expect(outcome.statusCode).toBe(500);
  });

  test("while too many active parts is still 503, for the worker to retry", async () => {
    const outcome: WriterInsertOutcome = await handleWriterInsert(
      request,
      depsFailingWith(tooManyParts()),
    );

    expect(outcome.statusCode).toBe(503);
  });
});

/*
 * ---------------------------------------------------------------------------
 * ROWS OVER MANY DAYS, ON THEIR OWN (#12716).
 *
 * A job's rows that fall on more than 100 days - the partitions ClickHouse
 * lets one insert write by default - are merged with no one else's: they
 * are inserted on their own, synchronously, under a token, allowed 1,000
 * partitions, and rows over more days even than that in slices of at most
 * 1,000 days. So no insert, and no shard's slice of one, holds more
 * partitions than ClickHouse takes: on a cluster, a slice over too many
 * days was refused by its shard in the background and held back the slices
 * queued after it. Other jobs' rows of today merge as before.
 * ---------------------------------------------------------------------------
 */
describe("a job's rows over more than 100 days are inserted on their own (#12716)", () => {
  // A table partitioned by the day of its rows' `time`, as LogItemV3 is.
  function partitionedTarget(
    getWriter: () => TelemetryFanInWriter,
    refuse: (insert: Insert, attempt: number) => Error | null = (): null => {
      return null;
    },
  ): { target: FanInInsertTarget; inserts: Array<Insert> } {
    const recorded: { target: FanInInsertTarget; inserts: Array<Insert> } =
      recordingTarget(getWriter, refuse);

    recorded.target.model = {
      tableName: "LogItemV3",
      partitionKey: "toYYYYMMDD(time)",
    };

    return recorded;
  }

  // An insert's rows, as ClickHouse would read them.
  function rowsOf(insert: Insert): Array<JSONObject> {
    return insert.body
      .split("\n")
      .filter((line: string): boolean => {
        return line.length > 0;
      })
      .map((line: string): JSONObject => {
        return JSON.parse(line) as JSONObject;
      });
  }

  // The jobs whose rows an insert holds.
  function jobsOf(insert: Insert): Array<string> {
    return Array.from(
      new Set(
        rowsOf(insert).map((row: JSONObject): string => {
          return String(row["job"]);
        }),
      ),
    ).sort();
  }

  // The days an insert's rows fall on.
  function daysOf(insert: Insert): number {
    return new Set(
      rowsOf(insert).map((row: JSONObject): string => {
        return String(row["time"]).substring(0, 10);
      }),
    ).size;
  }

  test("a job over 150 days goes in a synchronous insert of its own, under a token, allowed 1,000 partitions; the jobs of today merge without it", async () => {
    const { writer, sleeps } = makeWriter();
    const { target, inserts } = partitionedTarget(() => {
      return writer;
    });

    const results: Array<FanInSubmitResult> = [
      await writer.submit(target, rowsOverDays("first", 1)),
      await writer.submit(target, rowsOverDays("backfill", 150)),
      await writer.submit(target, rowsOverDays("last", 1)),
    ];
    await writer.flushAll();

    for (const result of results) {
      await expect(result.flushed).resolves.toBeUndefined();
    }

    expect(inserts).toHaveLength(2);

    const merged: Insert = inserts.find((insert: Insert): boolean => {
      return jobsOf(insert).includes("first");
    })!;
    const alone: Insert = inserts.find((insert: Insert): boolean => {
      return jobsOf(insert).includes("backfill");
    })!;

    expect(jobsOf(merged)).toEqual(["first", "last"]);
    expect(merged.clickhouseSettings?.["async_insert"]).toBe(1);

    expect(jobsOf(alone)).toEqual(["backfill"]);
    expect(daysOf(alone)).toBe(150);
    expect(alone.clickhouseSettings).toEqual(
      expect.objectContaining({
        async_insert: 0,
        max_partitions_per_insert_block: "1000",
      }),
    );
    expect(alone.dedupToken).toMatch(/^fanin:LogItemV3:/);
    expect(alone.dedupToken).not.toBe(merged.dedupToken);

    // Nothing was refused, so nothing made again or waited for.
    expect(rowsCounted).not.toHaveBeenCalled();
    expect(sleeps).toEqual([]);
  });

  test("a job over 1,200 days goes in two slices of at most 1,000 days, each on its own under its own token; its ack waits for both", async () => {
    const { writer } = makeWriter();
    const { target, inserts } = partitionedTarget(() => {
      return writer;
    });

    const result: FanInSubmitResult = await writer.submit(
      target,
      rowsOverDays("backfill", 1200),
    );
    await writer.flushAll();
    await expect(result.flushed).resolves.toBeUndefined();

    expect(inserts).toHaveLength(2);
    expect(
      inserts.map((insert: Insert): number => {
        return daysOf(insert);
      }),
    ).toEqual([1000, 200]);

    for (const insert of inserts) {
      expect(insert.clickhouseSettings).toEqual(
        expect.objectContaining({
          async_insert: 0,
          max_partitions_per_insert_block: "1000",
        }),
      );
    }

    const tokens: Array<string | undefined> = inserts.map(
      (insert: Insert): string | undefined => {
        return insert.dedupToken;
      },
    );
    expect(tokens[0]).toMatch(/^fanin:LogItemV3:.+:1\/2$/);
    expect(tokens[1]).toBe(tokens[0]!.replace(/1\/2$/, "2/2"));
  });

  test("a slice ClickHouse refuses for good fails the job; the slice stored before stays stored", async () => {
    const { writer } = makeWriter();
    const { target, inserts } = partitionedTarget(
      () => {
        return writer;
      },
      (insert: Insert): Error | null => {
        // A row of the second slice ClickHouse cannot read.
        return insert.dedupToken?.endsWith("2/2")
          ? new ClickHouseError({
              message: "Cannot parse input: expected '\"' before: 'x'",
              code: "27",
              type: "CANNOT_PARSE_INPUT_ASSERTION_FAILED",
            })
          : null;
      },
    );

    const result: FanInSubmitResult = await writer.submit(
      target,
      rowsOverDays("backfill", 1200),
    );
    const failed: Promise<Error> = captureRejection(result.flushed);
    await writer.flushAll();

    expect(await failed).toBeInstanceOf(FanInInsertError);
    expect(
      inserts.map((insert: Insert): string | undefined => {
        return insert.dedupToken?.slice(-3);
      }),
    ).toEqual(["1/2", "2/2"]);
  });

  test("a slice is retried under its token, and held as the job's rows may be", async () => {
    const { writer, sleeps } = makeWriter();
    const { target, inserts } = partitionedTarget(
      () => {
        return writer;
      },
      (_insert: Insert, attempt: number): Error | null => {
        // ClickHouse overloaded for the first few tries.
        return attempt <= 4 ? memoryLimit() : null;
      },
    );

    const result: FanInSubmitResult = await writer.submit(
      target,
      rowsOverDays("backfill", 150),
      { mayBeHeld: true },
    );
    await writer.flushAll();
    await expect(result.flushed).resolves.toBeUndefined();

    // The same insert each time, under the same token: held, then taken.
    expect(inserts).toHaveLength(5);
    expect(
      new Set(
        inserts.map((insert: Insert): string | undefined => {
          return insert.dedupToken;
        }),
      ).size,
    ).toBe(1);
    expect(sleeps.length).toBeGreaterThanOrEqual(4);
  });

  test("keeps a token the job was handed, numbering its slices", async () => {
    const { writer } = makeWriter();
    const { target, inserts } = partitionedTarget(() => {
      return writer;
    });

    const result: FanInSubmitResult = await writer.submit(
      target,
      rowsOverDays("costs", 1500),
      { dedupToken: "k8s-cost:cluster-1:2025" },
    );
    await writer.flushAll();
    await result.flushed;

    expect(
      inserts.map((insert: Insert): string | undefined => {
        return insert.dedupToken;
      }),
    ).toEqual(["k8s-cost:cluster-1:2025:1/2", "k8s-cost:cluster-1:2025:2/2"]);
  });

  test("leaves rows over up to 100 days, and a table partitioned by anything else, to merge as before", async () => {
    const { writer } = makeWriter();
    const { target, inserts } = partitionedTarget(() => {
      return writer;
    });
    const unpartitioned: { target: FanInInsertTarget; inserts: Array<Insert> } =
      recordingTarget(
        () => {
          return writer;
        },
        (): null => {
          return null;
        },
      );
    unpartitioned.target.model = {
      tableName: "LogItemV3Rollup",
      partitionKey: "tuple()",
    };

    await writer.submit(target, rowsOverDays("hundred", 100));
    await writer.submit(target, rowsOverDays("today", 1));
    await writer.submit(unpartitioned.target, rowsOverDays("backfill", 500));
    await writer.flushAll();

    expect(inserts).toHaveLength(1);
    expect(jobsOf(inserts[0]!)).toEqual(["hundred", "today"]);
    expect(inserts[0]!.clickhouseSettings?.["async_insert"]).toBe(1);

    expect(unpartitioned.inserts).toHaveLength(1);
    expect(unpartitioned.inserts[0]!.clickhouseSettings?.["async_insert"]).toBe(
      1,
    );
  });

  test("through the telemetry writer, a worker's job over 150 days reaches ClickHouse on its own, synchronously, under its token", async () => {
    // The writer tier: a writer of its own, inserting into the table.
    const tier: { writer: TelemetryFanInWriter; sleeps: Array<number> } =
      makeWriter({ maxWaitMs: 10 });
    const { target, inserts } = partitionedTarget(() => {
      return tier.writer;
    });
    const deps: WriterInsertDeps = {
      resolveTarget: (): FanInInsertTarget => {
        return target;
      },
      submit: (
        submitTarget: FanInInsertTarget,
        rows: Array<JSONObject>,
        options: WriterSubmitOptions,
      ): Promise<FanInSubmitResult> => {
        return tier.writer.submit(submitTarget, rows, options);
      },
      submitLines: (
        submitTarget: FanInInsertTarget,
        lines: InsertLines,
        options: WriterSubmitOptions,
      ): Promise<FanInSubmitResult> => {
        return tier.writer.submitLines(submitTarget, lines, options);
      },
      forwardingEnabled: false,
      waitForAsyncInsert: true,
    };

    // A worker, posting its groups to the writer tier.
    const worker: { writer: TelemetryFanInWriter; sleeps: Array<number> } =
      makeWriter();
    worker.writer.setInsertTransport(
      async (
        transportTarget: FanInInsertTarget,
        rows: Array<JSONObject>,
        options: {
          dedupToken: string;
          clickhouseSettings: ClickHouseSettings | undefined;
        },
      ): Promise<void> => {
        const outcome: WriterInsertOutcome = await handleWriterInsert(
          {
            tableName: transportTarget.model.tableName,
            rows: rows,
            dedupToken: options.dedupToken,
            ...(options.clickhouseSettings
              ? {
                  clickhouseSettings:
                    options.clickhouseSettings as unknown as JSONObject,
                }
              : {}),
          },
          deps,
        );

        if (outcome.statusCode !== 200) {
          throw new Error(`writer answered ${outcome.statusCode}`);
        }
      },
    );

    const backfill: FanInSubmitResult = await worker.writer.submit(
      target,
      rowsOverDays("backfill", 150),
    );
    const today: FanInSubmitResult = await worker.writer.submit(
      target,
      rowsOverDays("today", 1),
    );
    await worker.writer.flushAll();
    await tier.writer.flushAll();
    await expect(backfill.flushed).resolves.toBeUndefined();
    await expect(today.flushed).resolves.toBeUndefined();

    const alone: Insert = inserts.find((insert: Insert): boolean => {
      return jobsOf(insert).includes("backfill");
    })!;

    expect(jobsOf(alone)).toEqual(["backfill"]);
    expect(alone.clickhouseSettings).toEqual(
      expect.objectContaining({
        async_insert: 0,
        max_partitions_per_insert_block: "1000",
      }),
    );
    expect(alone.dedupToken).toMatch(/^fanin:LogItemV3:/);
  });
});
