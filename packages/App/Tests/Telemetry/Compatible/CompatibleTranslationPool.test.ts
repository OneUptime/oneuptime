import path from "path";
import zlib from "zlib";
import { afterEach, describe, expect, test } from "@jest/globals";
import logger from "Common/Server/Utils/Logger";
import { JSONObject } from "Common/Types/JSON";
import { CompatibleBodyError } from "../../../FeatureSet/Telemetry/Utils/Compatible/CompatibleBodyDecoding";
import { CompatibleQueueUnavailableError } from "../../../FeatureSet/Telemetry/Utils/Compatible/CompatibleIngestFailure";
import CompatibleTranslation, {
  CompatibleStagedSignal,
  CompatibleTranslationKind,
  CompatibleTranslationResult,
  CompatibleTranslationTask,
} from "../../../FeatureSet/Telemetry/Utils/Compatible/CompatibleTranslation";
import CompatibleTranslator, {
  COMPATIBLE_TRANSLATION_WORKER_PATH,
  CompatibleTranslationPool,
  CompatibleTranslationPoolOptions,
  MAX_IN_FLIGHT_BYTES,
  MAX_QUEUED_BYTES,
} from "../../../FeatureSet/Telemetry/Utils/Compatible/CompatibleTranslationPool";
import { LokiPushError } from "../../../FeatureSet/Telemetry/Utils/Compatible/LokiPush";
import {
  PrometheusRemoteWriteVersion,
  WriteRequestV1,
} from "../../../FeatureSet/Telemetry/Utils/Compatible/PrometheusRemoteWrite";
import { snappyCompress } from "./SnappyTestCompressor";

/*
 * The compatible endpoints' translation threads (#12278): a request's body
 * is translated in a thread and comes back as the request thread would
 * have made it, its errors as the classes the endpoints answer in their
 * own words. Threads start as requests come, up to the pool's size, and
 * stop when idle; large bodies are translated one at a time; past the
 * bodies a pool may hold waiting, a request is refused as a full queue is
 * (503); a thread that stops fails only the request it held; and a thread
 * that cannot start leaves the pool translating on the request thread, as
 * before. The real thread is used where what it answers matters; a thread
 * that speaks its messages and does what its body says, where the pool's
 * own workings are tested.
 */

// An error class, as instanceof takes it.
type ErrorClass = new (...args: Array<never>) => Error;

const FIXTURES: string = path.join(__dirname, "Fixtures");
const ECHO_THREAD: string = path.join(FIXTURES, "TranslationThreadEcho.cjs");
const THREAD_THAT_CANNOT_START: string = path.join(
  FIXTURES,
  "TranslationThreadCannotStart.cjs",
);
const THREAD_NEVER_READY: string = path.join(
  FIXTURES,
  "TranslationThreadNeverReady.cjs",
);

const pools: Array<CompatibleTranslationPool> = [];

const poolOf: (
  options: CompatibleTranslationPoolOptions,
) => CompatibleTranslationPool = (
  options: CompatibleTranslationPoolOptions,
): CompatibleTranslationPool => {
  const pool: CompatibleTranslationPool = new CompatibleTranslationPool(
    options,
  );
  pools.push(pool);
  return pool;
};

afterEach(async () => {
  for (const pool of pools.splice(0)) {
    await pool.close();
  }

  jest.restoreAllMocks();
});

const HEC_RAW: CompatibleTranslationTask = {
  kind: CompatibleTranslationKind.SplunkHecRaw,
  encoding: "none",
  defaults: { sourcetype: "syslog", host: "web-1" },
  serviceName: "checkout",
};

const HEC_EVENTS: CompatibleTranslationTask = {
  kind: CompatibleTranslationKind.SplunkHecEvents,
  encoding: "gzip",
  defaults: {},
};

const HEC_BATCH: Buffer = zlib.gzipSync(
  Buffer.from(
    '{"time": 1700000000.123, "host": "web-1", "event": {"message": "payment failed", "level": "error"}}\n' +
      '{"time": 1700000001, "event": "metric", "fields": {"metric_name:cpu.usage": 42.5}}',
  ),
);

const PROMETHEUS: CompatibleTranslationTask = {
  kind: CompatibleTranslationKind.PrometheusRemoteWrite,
  encoding: "snappy",
  version: PrometheusRemoteWriteVersion.V1,
};

const remoteWrite: (request: JSONObject) => Buffer = (
  request: JSONObject,
): Buffer => {
  return snappyCompress(
    Buffer.from(
      WriteRequestV1.encode(WriteRequestV1.fromObject(request)).finish(),
    ),
  );
};

const UP: Buffer = remoteWrite({
  timeseries: [
    {
      labels: [
        { name: "__name__", value: "up" },
        { name: "job", value: "node" },
      ],
      samples: [{ value: 1, timestamp: 1700000000000 }],
    },
  ],
});

/*
 * A result's staged signals as the JSON the worker reads - the time each
 * record was received at ("now", which a HEC translation stamps) as such.
 */
const jsonOf: (result: CompatibleTranslationResult) => Array<string> = (
  result: CompatibleTranslationResult,
): Array<string> => {
  return result.signals.map((signal: CompatibleStagedSignal): string => {
    return (
      signal.encoding === "zstd"
        ? zlib.zstdDecompressSync(signal.body)
        : signal.body
    )
      .toString("utf8")
      .replace(
        /"observedTimeUnixNano":"\d+"/g,
        '"observedTimeUnixNano":"<now>"',
      );
  });
};

// What the echo thread says of a request it translated.
interface EchoTrace {
  threadId: number;
  start: number;
  end: number;
  kind: string;
}

const traceOf: (result: CompatibleTranslationResult) => EchoTrace = (
  result: CompatibleTranslationResult,
): EchoTrace => {
  return JSON.parse(result.eventId as string) as EchoTrace;
};

const echoPool: (
  options?: Partial<CompatibleTranslationPoolOptions>,
) => CompatibleTranslationPool = (
  options?: Partial<CompatibleTranslationPoolOptions>,
): CompatibleTranslationPool => {
  return poolOf({ threads: 2, workerPath: ECHO_THREAD, ...options });
};

const translateEcho: (
  pool: CompatibleTranslationPool,
  text: string,
) => Promise<CompatibleTranslationResult> = (
  pool: CompatibleTranslationPool,
  text: string,
): Promise<CompatibleTranslationResult> => {
  return pool.translate(HEC_RAW, Buffer.from(text));
};

describe("translating in the real thread", () => {
  test("a request is translated in a thread, into exactly what the request thread makes of it", async () => {
    const pool: CompatibleTranslationPool = poolOf({ threads: 1 });

    const [threaded, inline] = await Promise.all([
      pool.translate(HEC_EVENTS, HEC_BATCH),
      CompatibleTranslation.translate(HEC_EVENTS, HEC_BATCH),
    ]);

    expect(pool.isInline).toBe(false);
    expect(pool.threadCount).toBe(1);
    expect(jsonOf(threaded)).toEqual(jsonOf(inline));
    expect(
      threaded.signals.map((signal: CompatibleStagedSignal) => {
        return [
          signal.signal,
          signal.encoding,
          signal.jsonBytes,
          signal.records,
        ];
      }),
    ).toEqual(
      inline.signals.map((signal: CompatibleStagedSignal) => {
        return [
          signal.signal,
          signal.encoding,
          signal.jsonBytes,
          signal.records,
        ];
      }),
    );
    expect(threaded.ingestBytes).toBe(inline.ingestBytes);
    // Each staged body comes back as a Buffer the queue can store.
    expect(Buffer.isBuffer(threaded.signals[0]!.body)).toBe(true);
  });

  test("remote write's outcome comes back with it: what was written, and what was refused", async () => {
    const pool: CompatibleTranslationPool = poolOf({ threads: 1 });
    const partial: Buffer = remoteWrite({
      timeseries: [
        {
          labels: [{ name: "__name__", value: "up" }],
          samples: [{ value: 1, timestamp: 1700000000000 }],
        },
        {
          labels: [{ name: "job", value: "node" }],
          samples: [{ value: 3, timestamp: 1700000000000 }],
        },
      ],
    });

    const result: CompatibleTranslationResult = await pool.translate(
      PROMETHEUS,
      partial,
    );

    expect(result.prometheus).toEqual(
      (await CompatibleTranslation.translate(PROMETHEUS, partial)).prometheus,
    );
    expect(result.prometheus!.refused).toMatch(/^Refused 1 sample/);
    expect(result.prometheus!.hasMetrics).toBe(true);
  });

  test("a body is handed over as a copy: the request keeps its own, unchanged", async () => {
    const pool: CompatibleTranslationPool = poolOf({ threads: 1 });
    const body: Buffer = Buffer.from(UP);

    await pool.translate(PROMETHEUS, body);

    expect(body.equals(UP)).toBe(true);
  });

  test.each<
    [string, CompatibleTranslationTask, Buffer, ErrorClass, number, RegExp]
  >([
    [
      "a translator's own error (Loki's)",
      {
        kind: CompatibleTranslationKind.LokiPush,
        encoding: "none",
        isProtobuf: true,
      },
      Buffer.from([0x0a, 0x03, 0x01, 0x02, 0x03]),
      LokiPushError,
      400,
      /must be snappy-compressed/,
    ],
    [
      "a body that is not the gzip it says",
      { ...HEC_EVENTS },
      Buffer.from("not gzip"),
      CompatibleBodyError,
      400,
      /not valid gzip data/,
    ],
    [
      "a snappy bomb (a few bytes that declare 4 GiB)",
      PROMETHEUS,
      Buffer.from([0xff, 0xff, 0xff, 0xff, 0x0f, 0x00, 0x61]),
      CompatibleBodyError,
      413,
      /may not decompress to more than/,
    ],
  ])(
    "%s comes back as its own class, with its status and words",
    async (
      _name: string,
      task: CompatibleTranslationTask,
      body: Buffer,
      errorClass: ErrorClass,
      statusCode: number,
      message: RegExp,
    ) => {
      const pool: CompatibleTranslationPool = poolOf({ threads: 1 });

      const threadedError: unknown = await pool.translate(task, body).then(
        () => {
          return null;
        },
        (error: unknown) => {
          return error;
        },
      );
      const inlineError: unknown = await CompatibleTranslation.translate(
        task,
        body,
      ).then(
        () => {
          return null;
        },
        (error: unknown) => {
          return error;
        },
      );

      expect(threadedError).toBeInstanceOf(errorClass);
      expect((threadedError as Error).message).toMatch(message);
      expect((threadedError as Error).message).toBe(
        (inlineError as Error).message,
      );
      expect((threadedError as { statusCode: number }).statusCode).toBe(
        statusCode,
      );
      // The thread is still there for the next request.
      expect(pool.threadCount).toBe(1);
      expect(pool.isInline).toBe(false);
    },
  );

  test("the request thread runs while a thread translates", async () => {
    const pool: CompatibleTranslationPool = poolOf({ threads: 1 });

    // Warm: the thread started and loaded the translators.
    await pool.translate(PROMETHEUS, UP);

    // A HEC raw body of 100,000 lines: a translation of a good while.
    const lines: Buffer = Buffer.from(
      Array.from({ length: 100_000 }, (_: unknown, index: number) => {
        return `line ${index} level=info msg="a request was served"`;
      }).join("\n"),
    );

    let timerFiredAt: number = 0;
    const timer: Promise<void> = new Promise<void>((resolve: () => void) => {
      setTimeout(() => {
        timerFiredAt = Date.now();
        resolve();
      }, 1);
    });

    const result: CompatibleTranslationResult = await pool.translate(
      HEC_RAW,
      lines,
    );
    const translatedAt: number = Date.now();
    await timer;

    expect(result.logCount).toBe(100_000);
    // The timer the request thread set ran before the translation was done.
    expect(timerFiredAt).toBeGreaterThan(0);
    expect(timerFiredAt).toBeLessThanOrEqual(translatedAt);
  });

  test("the process's pool can be swapped, and is the one the endpoints translate with", async () => {
    const pool: CompatibleTranslationPool = poolOf({ threads: 0 });
    const previous: CompatibleTranslationPool =
      CompatibleTranslator.usePool(pool);

    try {
      expect(CompatibleTranslator.getPool()).toBe(pool);

      const result: CompatibleTranslationResult =
        await CompatibleTranslator.translate(PROMETHEUS, UP);

      expect(result.prometheus!.samplesWritten).toBe(1);
    } finally {
      CompatibleTranslator.usePool(previous);
    }
  });

  test("the thread's script is the one the image ships, beside the pool", () => {
    expect(path.basename(COMPATIBLE_TRANSLATION_WORKER_PATH)).toBe(
      "CompatibleTranslationWorker.cjs",
    );
  });
});

describe("the pool's threads", () => {
  test("start as requests come, up to the pool's size, and every request is answered in turn", async () => {
    const pool: CompatibleTranslationPool = echoPool({ threads: 2 });

    const results: Array<CompatibleTranslationResult> = await Promise.all(
      Array.from({ length: 8 }, (_: unknown, index: number) => {
        return translateEcho(pool, `busy:100 request ${index}`);
      }),
    );

    expect(pool.threadCount).toBe(2);
    expect(
      results.map((result: CompatibleTranslationResult) => {
        return result.signals[0]!.body.toString("utf8");
      }),
    ).toEqual(
      Array.from({ length: 8 }, (_: unknown, index: number) => {
        return `busy:100 request ${index}`;
      }),
    );
    expect(
      new Set(
        results.map((result: CompatibleTranslationResult) => {
          return traceOf(result).threadId;
        }),
      ).size,
    ).toBe(2);
    expect(pool.queuedBytes).toBe(0);
    expect(pool.translatingBytes).toBe(0);
  });

  test("small bodies are translated side by side", async () => {
    const pool: CompatibleTranslationPool = echoPool({ threads: 2 });

    // Both threads started and ready.
    await Promise.all([
      translateEcho(pool, "busy:50 warm"),
      translateEcho(pool, "busy:50 warm"),
    ]);

    const [first, second] = await Promise.all([
      translateEcho(pool, "busy:300 a"),
      translateEcho(pool, "busy:300 b"),
    ]);

    // They overlapped.
    expect(traceOf(second).start).toBeLessThan(traceOf(first).end);
    expect(traceOf(first).start).toBeLessThan(traceOf(second).end);
  });

  test("large bodies are translated one at a time, as the request thread translated every body", async () => {
    const pool: CompatibleTranslationPool = echoPool({
      threads: 2,
      maxInFlightBytes: 100,
    });

    await Promise.all([
      translateEcho(pool, "busy:50 warm"),
      translateEcho(pool, "busy:50 warm"),
    ]);

    const large: (name: string) => string = (name: string): string => {
      return `busy:200 ${name} ${"x".repeat(80)}`;
    };

    const [first, second] = await Promise.all([
      translateEcho(pool, large("a")),
      translateEcho(pool, large("b")),
    ]);

    // The second started only once the first was done.
    expect(traceOf(second).start).toBeGreaterThanOrEqual(traceOf(first).end);
    expect(pool.translatingBytes).toBe(0);
  });

  test("past the bodies it may hold waiting, a request is refused as a full queue is - and said so once", async () => {
    const warn: jest.SpyInstance = jest
      .spyOn(logger, "warn")
      .mockImplementation(() => {
        return undefined as never;
      });
    const pool: CompatibleTranslationPool = echoPool({
      threads: 1,
      maxQueuedBytes: 30,
    });

    const body: string = "busy:400 twenty bytes"; // 21 bytes.

    // A thread started and ready.
    await translateEcho(pool, "warm");

    // The first is translated, the second waits, the third would wait past 30 bytes.
    const first: Promise<CompatibleTranslationResult> = translateEcho(
      pool,
      body,
    );
    const second: Promise<CompatibleTranslationResult> = translateEcho(
      pool,
      body,
    );
    const third: Promise<CompatibleTranslationResult> = translateEcho(
      pool,
      body,
    );
    const fourth: Promise<CompatibleTranslationResult> = translateEcho(
      pool,
      body,
    );

    await expect(third).rejects.toBeInstanceOf(CompatibleQueueUnavailableError);
    await expect(fourth).rejects.toBeInstanceOf(
      CompatibleQueueUnavailableError,
    );
    await expect(first).resolves.toBeDefined();
    await expect(second).resolves.toBeDefined();
    expect(warn).toHaveBeenCalledTimes(1);
    expect(String(warn.mock.calls[0]![0])).toContain(
      "TELEMETRY_COMPATIBLE_INGEST_THREADS",
    );
  });

  test("a body larger than the whole allowance is still taken when nothing waits", async () => {
    const pool: CompatibleTranslationPool = echoPool({
      threads: 1,
      maxQueuedBytes: 10,
      maxInFlightBytes: 10,
    });

    const result: CompatibleTranslationResult = await translateEcho(
      pool,
      "a body of more than ten bytes",
    );

    expect(result.signals[0]!.body.toString("utf8")).toBe(
      "a body of more than ten bytes",
    );
  });

  test("a translator's error crosses back as its class", async () => {
    const pool: CompatibleTranslationPool = echoPool();

    const error: unknown = await translateEcho(pool, "fail").catch(
      (caught: unknown) => {
        return caught;
      },
    );

    expect(error).toBeInstanceOf(LokiPushError);
    expect((error as LokiPushError).statusCode).toBe(400);
  });

  test("a thread that stops while it translates fails that request alone, and the next request has a new thread", async () => {
    const error: jest.SpyInstance = jest
      .spyOn(logger, "error")
      .mockImplementation(() => {
        return undefined as never;
      });
    const pool: CompatibleTranslationPool = echoPool({ threads: 1 });

    const before: EchoTrace = traceOf(await translateEcho(pool, "before"));

    await expect(translateEcho(pool, "crash")).rejects.toThrow(
      /The translation thread stopped while it translated this request: it exited with code 3/,
    );
    expect(error).toHaveBeenCalledTimes(1);
    expect(String(error.mock.calls[0]![0])).toContain(
      "a translation thread stopped",
    );

    const after: EchoTrace = traceOf(await translateEcho(pool, "after"));

    expect(after.threadId).not.toBe(before.threadId);
    expect(pool.isInline).toBe(false);
    expect(pool.translatingBytes).toBe(0);
  });

  test("requests waiting behind a thread that stops are translated by the next", async () => {
    jest.spyOn(logger, "error").mockImplementation(() => {
      return undefined as never;
    });
    const pool: CompatibleTranslationPool = echoPool({ threads: 1 });

    await translateEcho(pool, "warm");

    const crashed: Promise<CompatibleTranslationResult> = translateEcho(
      pool,
      "crash",
    );
    const waiting: Promise<CompatibleTranslationResult> = translateEcho(
      pool,
      "waiting",
    );

    await expect(crashed).rejects.toThrow(/stopped/);
    expect((await waiting).signals[0]!.body.toString("utf8")).toBe("waiting");
  });

  test("a thread that cannot start leaves the pool translating on the request thread, said once", async () => {
    const error: jest.SpyInstance = jest
      .spyOn(logger, "error")
      .mockImplementation(() => {
        return undefined as never;
      });
    const pool: CompatibleTranslationPool = poolOf({
      threads: 2,
      workerPath: THREAD_THAT_CANNOT_START,
    });

    const [first, second] = await Promise.all([
      pool.translate(PROMETHEUS, UP),
      pool.translate(PROMETHEUS, UP),
    ]);
    const later: CompatibleTranslationResult = await pool.translate(
      PROMETHEUS,
      UP,
    );

    for (const result of [first, second, later]) {
      expect(result.prometheus!.samplesWritten).toBe(1);
      expect(jsonOf(result)).toEqual(
        jsonOf(await CompatibleTranslation.translate(PROMETHEUS, UP)),
      );
    }

    expect(pool.isInline).toBe(true);
    expect(error).toHaveBeenCalledTimes(1);
    expect(String(error.mock.calls[0]![0])).toContain(
      "translated on the request thread instead",
    );

    // The other thread it started is stopped too.
    for (let attempt: number = 0; attempt < 100; attempt++) {
      if (pool.threadCount === 0) {
        break;
      }

      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 20);
      });
    }

    expect(pool.threadCount).toBe(0);
  });

  test("so does a thread that does not start in time", async () => {
    const error: jest.SpyInstance = jest
      .spyOn(logger, "error")
      .mockImplementation(() => {
        return undefined as never;
      });
    const pool: CompatibleTranslationPool = poolOf({
      threads: 1,
      workerPath: THREAD_NEVER_READY,
      startTimeoutMs: 300,
    });

    const result: CompatibleTranslationResult = await pool.translate(
      PROMETHEUS,
      UP,
    );

    expect(result.prometheus!.samplesWritten).toBe(1);
    expect(pool.isInline).toBe(true);
    expect(String(error.mock.calls[0]![0])).toContain(
      "it did not start within",
    );
  });

  test("an idle thread stops, and the next request starts another", async () => {
    const pool: CompatibleTranslationPool = echoPool({
      threads: 1,
      idleTimeoutMs: 100,
    });

    const first: EchoTrace = traceOf(await translateEcho(pool, "first"));
    expect(pool.threadCount).toBe(1);

    for (let attempt: number = 0; attempt < 100; attempt++) {
      if (pool.threadCount === 0) {
        break;
      }

      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 20);
      });
    }

    expect(pool.threadCount).toBe(0);

    const second: EchoTrace = traceOf(await translateEcho(pool, "second"));

    expect(second.threadId).not.toBe(first.threadId);
    expect(pool.isInline).toBe(false);
  });

  test("closing fails what a thread holds and translates what waits on the request thread", async () => {
    const pool: CompatibleTranslationPool = echoPool({ threads: 1 });

    await translateEcho(pool, "warm");

    const held: Promise<CompatibleTranslationResult> = translateEcho(
      pool,
      "busy:500 held",
    );
    const waiting: Promise<CompatibleTranslationResult> = translateEcho(
      pool,
      "a waiting line",
    );

    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 50);
    });
    await pool.close();

    await expect(held).rejects.toThrow(/stopped/);

    // Translated by the real translation, on the request thread.
    const result: CompatibleTranslationResult = await waiting;
    expect(result.logCount).toBe(1);
    expect(pool.threadCount).toBe(0);

    // A closed pool translates on the request thread.
    expect(
      (await pool.translate(PROMETHEUS, UP)).prometheus!.samplesWritten,
    ).toBe(1);
  });

  test("no threads (TELEMETRY_COMPATIBLE_INGEST_THREADS=0) translates on the request thread, as before", async () => {
    const translate: jest.SpyInstance = jest.spyOn(
      CompatibleTranslation,
      "translate",
    );
    const pool: CompatibleTranslationPool = poolOf({
      threads: 0,
      workerPath: THREAD_THAT_CANNOT_START,
    });

    const result: CompatibleTranslationResult = await pool.translate(
      PROMETHEUS,
      UP,
    );

    expect(result.prometheus!.samplesWritten).toBe(1);
    expect(translate).toHaveBeenCalledTimes(1);
    expect(pool.isInline).toBe(true);
    expect(pool.threadCount).toBe(0);
  });

  test("its allowances hold a busy pod's ordinary requests and any one body", () => {
    // A 2,000-sample remote write is about 75 KB; one body is 32 MiB at most.
    expect(MAX_IN_FLIGHT_BYTES).toBeGreaterThanOrEqual(4 * 1024 * 1024);
    expect(MAX_QUEUED_BYTES).toBeGreaterThanOrEqual(32 * 1024 * 1024);
  });
});
