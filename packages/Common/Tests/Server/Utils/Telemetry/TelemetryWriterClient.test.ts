import {
  FanInInsertTarget,
  FanInInsertTransport,
  TransientInsertError,
} from "../../../../Server/Utils/Telemetry/TelemetryFanInWriter";
import {
  TELEMETRY_WRITER_INSERT_ROUTE,
  WriterPostFn,
  WriterPostResult,
  createTelemetryWriterTransport,
  estimateMinRowJsonBytes,
  getGroupSplit,
  getTelemetryWriterRequestTimeoutMs,
  getTelemetryWriterUrl,
  isTelemetryWriterCompressionEnabled,
  isTelemetryWriterForwardingEnabled,
} from "../../../../Server/Utils/Telemetry/TelemetryWriterClient";
import API from "../../../../Utils/API";
import HTTPResponse from "../../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../../Types/JSON";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import zlib from "zlib";

/*
 * The worker-side transport for the telemetry-writer tier. All tests inject
 * a fake post function — no network, no ClickHouse.
 */

const TARGET: FanInInsertTarget = {
  model: { tableName: "LogTable" },
  insertJsonRows: async (): Promise<void> => {
    throw new Error("the remote transport must never insert directly");
  },
};

type PostCall = {
  url: string;
  body: JSONObject;
  timeoutMs: number;
};

function makePost(results: Array<WriterPostResult>): {
  post: WriterPostFn;
  calls: Array<PostCall>;
} {
  const calls: Array<PostCall> = [];
  const post: WriterPostFn = async (
    args: PostCall,
  ): Promise<WriterPostResult> => {
    calls.push(args);
    const result: WriterPostResult | undefined = results.shift();
    if (!result) {
      throw new Error("no scripted result left");
    }
    return result;
  };
  return { post, calls };
}

describe("TelemetryWriterClient", () => {
  const savedUrl: string | undefined = process.env["TELEMETRY_WRITER_URL"];
  const savedTimeout: string | undefined =
    process.env["TELEMETRY_WRITER_REQUEST_TIMEOUT_MS"];
  const savedMaxBody: string | undefined =
    process.env["TELEMETRY_WRITER_MAX_BODY_BYTES"];
  const savedCompress: string | undefined =
    process.env["TELEMETRY_WRITER_COMPRESS"];

  beforeEach(() => {
    process.env["TELEMETRY_WRITER_URL"] = "http://telemetry-writer:3002";
    delete process.env["TELEMETRY_WRITER_REQUEST_TIMEOUT_MS"];
    delete process.env["TELEMETRY_WRITER_MAX_BODY_BYTES"];
    delete process.env["TELEMETRY_WRITER_COMPRESS"];
  });

  afterEach(() => {
    jest.restoreAllMocks();
    if (savedUrl === undefined) {
      delete process.env["TELEMETRY_WRITER_URL"];
    } else {
      process.env["TELEMETRY_WRITER_URL"] = savedUrl;
    }
    if (savedTimeout === undefined) {
      delete process.env["TELEMETRY_WRITER_REQUEST_TIMEOUT_MS"];
    } else {
      process.env["TELEMETRY_WRITER_REQUEST_TIMEOUT_MS"] = savedTimeout;
    }
    if (savedMaxBody === undefined) {
      delete process.env["TELEMETRY_WRITER_MAX_BODY_BYTES"];
    } else {
      process.env["TELEMETRY_WRITER_MAX_BODY_BYTES"] = savedMaxBody;
    }
    if (savedCompress === undefined) {
      delete process.env["TELEMETRY_WRITER_COMPRESS"];
    } else {
      process.env["TELEMETRY_WRITER_COMPRESS"] = savedCompress;
    }
  });

  describe("configuration", () => {
    test("forwarding is disabled when TELEMETRY_WRITER_URL is unset or blank", () => {
      delete process.env["TELEMETRY_WRITER_URL"];
      expect(getTelemetryWriterUrl()).toBeNull();
      expect(isTelemetryWriterForwardingEnabled()).toBe(false);

      process.env["TELEMETRY_WRITER_URL"] = "   ";
      expect(isTelemetryWriterForwardingEnabled()).toBe(false);
    });

    test("a trailing slash is normalized away", () => {
      process.env["TELEMETRY_WRITER_URL"] = "http://writer:3002/";
      expect(getTelemetryWriterUrl()).toBe("http://writer:3002");
    });

    test("request timeout defaults to 90s (under the BullMQ lock) and honors the env override", () => {
      expect(getTelemetryWriterRequestTimeoutMs()).toBe(90_000);
      process.env["TELEMETRY_WRITER_REQUEST_TIMEOUT_MS"] = "5000";
      expect(getTelemetryWriterRequestTimeoutMs()).toBe(5000);
      process.env["TELEMETRY_WRITER_REQUEST_TIMEOUT_MS"] = "not-a-number";
      expect(getTelemetryWriterRequestTimeoutMs()).toBe(90_000);
    });
  });

  describe("request shape", () => {
    test("posts table, rows, token, and settings to the insert route", async () => {
      const { post, calls } = makePost([{ statusCode: 200 }]);
      const transport: FanInInsertTransport =
        createTelemetryWriterTransport(post);

      await transport(TARGET, [{ a: 1 }, { a: 2 }], {
        dedupToken: "job-1:LogTable:0",
        clickhouseSettings: { async_insert: 1 },
      });

      expect(calls).toHaveLength(1);
      expect(calls[0]!.url).toBe(
        `http://telemetry-writer:3002${TELEMETRY_WRITER_INSERT_ROUTE}`,
      );
      expect(calls[0]!.timeoutMs).toBe(90_000);
      expect(calls[0]!.body).toEqual({
        tableName: "LogTable",
        rows: [{ a: 1 }, { a: 2 }],
        dedupToken: "job-1:LogTable:0",
        clickhouseSettings: { async_insert: 1 },
      });
    });

    test("omits clickhouseSettings from the body when not set", async () => {
      const { post, calls } = makePost([{ statusCode: 200 }]);
      const transport: FanInInsertTransport =
        createTelemetryWriterTransport(post);

      await transport(TARGET, [{ a: 1 }], {
        dedupToken: "t",
        clickhouseSettings: undefined,
      });

      expect(
        Object.prototype.hasOwnProperty.call(
          calls[0]!.body,
          "clickhouseSettings",
        ),
      ).toBe(false);
    });

    test("throws a permanent error when the URL is not configured", async () => {
      delete process.env["TELEMETRY_WRITER_URL"];
      const { post } = makePost([]);
      const transport: FanInInsertTransport =
        createTelemetryWriterTransport(post);

      await expect(
        transport(TARGET, [{ a: 1 }], {
          dedupToken: "t",
          clickhouseSettings: undefined,
        }),
      ).rejects.toThrow("TELEMETRY_WRITER_URL is not configured");
    });
  });

  describe("status classification", () => {
    const transientStatuses: Array<number> = [429, 502, 503, 504, 0, -1];
    for (const status of transientStatuses) {
      test(`status ${status} throws TransientInsertError (retry, same token)`, async () => {
        const { post } = makePost([
          { statusCode: status, errorMessage: "nope" },
        ]);
        const transport: FanInInsertTransport =
          createTelemetryWriterTransport(post);

        await expect(
          transport(TARGET, [{ a: 1 }], {
            dedupToken: "t",
            clickhouseSettings: undefined,
          }),
        ).rejects.toBeInstanceOf(TransientInsertError);
      });
    }

    const permanentStatuses: Array<number> = [400, 401, 403, 422, 500];
    for (const status of permanentStatuses) {
      test(`status ${status} throws a permanent (non-transient) error`, async () => {
        const { post } = makePost([
          { statusCode: status, errorMessage: "bad" },
        ]);
        const transport: FanInInsertTransport =
          createTelemetryWriterTransport(post);

        const err: Error = await transport(TARGET, [{ a: 1 }], {
          dedupToken: "t",
          clickhouseSettings: undefined,
        }).then(
          () => {
            throw new Error("expected rejection");
          },
          (e: Error) => {
            return e;
          },
        );
        expect(err).not.toBeInstanceOf(TransientInsertError);
        expect(err.message).toContain(`status ${status}`);
        expect(err.message).toContain("LogTable");
      });
    }

    test("2xx resolves", async () => {
      const { post } = makePost([{ statusCode: 200 }]);
      const transport: FanInInsertTransport =
        createTelemetryWriterTransport(post);
      await expect(
        transport(TARGET, [{ a: 1 }], {
          dedupToken: "t",
          clickhouseSettings: undefined,
        }),
      ).resolves.toBeUndefined();
    });
  });

  describe("byte-aware splitting", () => {
    test("a body over TELEMETRY_WRITER_MAX_BODY_BYTES splits into sequential halves with derived tokens", async () => {
      // The 4-row body serializes to ~98 bytes; a 90-byte cap forces one halving.
      process.env["TELEMETRY_WRITER_MAX_BODY_BYTES"] = "90";
      const { post, calls } = makePost([
        { statusCode: 200 },
        { statusCode: 200 },
      ]);
      const transport: FanInInsertTransport =
        createTelemetryWriterTransport(post);

      const rows: Array<JSONObject> = [{ a: 1 }, { a: 2 }, { a: 3 }, { a: 4 }];
      await transport(TARGET, rows, {
        dedupToken: "job-1:LogTable:0",
        clickhouseSettings: undefined,
      });

      expect(calls).toHaveLength(2);
      expect(calls[0]!.body["dedupToken"]).toBe("job-1:LogTable:0#0");
      expect(calls[0]!.body["rows"]).toEqual([{ a: 1 }, { a: 2 }]);
      expect(calls[1]!.body["dedupToken"]).toBe("job-1:LogTable:0#1");
      expect(calls[1]!.body["rows"]).toEqual([{ a: 3 }, { a: 4 }]);
    });

    test("splitting recurses until halves fit, keeping row order and deterministic tokens", async () => {
      process.env["TELEMETRY_WRITER_MAX_BODY_BYTES"] = "100";
      const results: Array<WriterPostResult> = [];
      for (let i: number = 0; i < 8; i++) {
        results.push({ statusCode: 200 });
      }
      const { post, calls } = makePost(results);
      const transport: FanInInsertTransport =
        createTelemetryWriterTransport(post);

      const rows: Array<JSONObject> = [];
      for (let i: number = 0; i < 8; i++) {
        rows.push({ padded: `row-${i}-xxxxxxxxxx` });
      }
      await transport(TARGET, rows, {
        dedupToken: "t",
        clickhouseSettings: undefined,
      });

      // All rows arrive exactly once, in order, across the splits.
      const seen: Array<JSONObject> = calls.flatMap((call: PostCall) => {
        return call.body["rows"] as Array<JSONObject>;
      });
      expect(seen).toEqual(rows);
      // Every posted body fits the cap, and tokens are unique per part.
      const tokens: Array<string> = calls.map((call: PostCall) => {
        return call.body["dedupToken"] as string;
      });
      expect(new Set(tokens).size).toBe(tokens.length);
      for (const call of calls) {
        expect(
          Buffer.byteLength(JSON.stringify(call.body), "utf8"),
        ).toBeLessThanOrEqual(100);
      }
    });

    /*
     * A group is the submissions of several jobs, one after another. Split
     * in two posts, one could be stored and the other fail - so it is split
     * between submissions, never inside one: each job's rows go in one post,
     * stored together or not at all. A Kubernetes cost job's retry skips the
     * windows it finds stored (#11545), so a job split across posts could
     * have lost the rows of the one that failed.
     */
    test("an oversized group splits between submissions, never inside one", async () => {
      process.env["TELEMETRY_WRITER_MAX_BODY_BYTES"] = "120";
      const { post, calls } = makePost([
        { statusCode: 200 },
        { statusCode: 200 },
        { statusCode: 200 },
      ]);
      const transport: FanInInsertTransport =
        createTelemetryWriterTransport(post);

      // Three jobs' submissions: 3 rows, 1 row and 2 rows.
      const rows: Array<JSONObject> = [
        { job: "a", n: 1 },
        { job: "a", n: 2 },
        { job: "a", n: 3 },
        { job: "b", n: 1 },
        { job: "c", n: 1 },
        { job: "c", n: 2 },
      ];
      await transport(TARGET, rows, {
        dedupToken: "group",
        clickhouseSettings: undefined,
        submissionRowCounts: [3, 1, 2],
      });

      // Every row once, in order, and no job's rows in two posts.
      const posted: Array<Array<JSONObject>> = calls.map((call: PostCall) => {
        return call.body["rows"] as Array<JSONObject>;
      });
      expect(posted.flat()).toEqual(rows);
      expect(posted.length).toBeGreaterThan(1);

      const postsOfJob: Map<string, Set<number>> = new Map();
      posted.forEach((postRows: Array<JSONObject>, index: number): void => {
        for (const row of postRows) {
          const job: string = String(row["job"]);
          postsOfJob.set(job, (postsOfJob.get(job) || new Set()).add(index));
        }
      });
      for (const [, posts] of postsOfJob) {
        expect(posts.size).toBe(1);
      }

      // The first cut is at the end of the submission nearest the middle.
      expect(posted[0]).toEqual(rows.slice(0, 3));
    });

    test("a lone submission too big to post whole is halved by rows, as it always was", async () => {
      process.env["TELEMETRY_WRITER_MAX_BODY_BYTES"] = "90";
      const { post, calls } = makePost([
        { statusCode: 200 },
        { statusCode: 200 },
      ]);
      const transport: FanInInsertTransport =
        createTelemetryWriterTransport(post);

      const rows: Array<JSONObject> = [{ a: 1 }, { a: 2 }, { a: 3 }, { a: 4 }];
      await transport(TARGET, rows, {
        dedupToken: "job-1:LogTable:0",
        clickhouseSettings: undefined,
        submissionRowCounts: [4],
      });

      expect(calls).toHaveLength(2);
      expect(calls[0]!.body["rows"]).toEqual([{ a: 1 }, { a: 2 }]);
      expect(calls[1]!.body["rows"]).toEqual([{ a: 3 }, { a: 4 }]);
    });

    test("row counts that do not add up to the group are not trusted: halved by rows", async () => {
      process.env["TELEMETRY_WRITER_MAX_BODY_BYTES"] = "90";
      const { post, calls } = makePost([
        { statusCode: 200 },
        { statusCode: 200 },
      ]);
      const transport: FanInInsertTransport =
        createTelemetryWriterTransport(post);

      const rows: Array<JSONObject> = [{ a: 1 }, { a: 2 }, { a: 3 }, { a: 4 }];
      await transport(TARGET, rows, {
        dedupToken: "job-1:LogTable:0",
        clickhouseSettings: undefined,
        submissionRowCounts: [1, 1],
      });

      expect(calls).toHaveLength(2);
      expect(calls[0]!.body["rows"]).toEqual([{ a: 1 }, { a: 2 }]);
    });

    test("getGroupSplit cuts at the submission boundary nearest the middle, and carries each half's submissions", () => {
      expect(
        getGroupSplit({ rowCount: 6, submissionRowCounts: [3, 1, 2] }),
      ).toEqual({
        index: 3,
        firstRowCounts: [3],
        secondRowCounts: [1, 2],
      });
      expect(
        getGroupSplit({ rowCount: 4, submissionRowCounts: [1, 1, 1, 1] }),
      ).toEqual({
        index: 2,
        firstRowCounts: [1, 1],
        secondRowCounts: [1, 1],
      });
      // One boundary only: there, however lopsided.
      expect(
        getGroupSplit({ rowCount: 6, submissionRowCounts: [5, 1] }),
      ).toEqual({
        index: 5,
        firstRowCounts: [5],
        secondRowCounts: [1],
      });
    });

    test("getGroupSplit halves by rows a lone submission, and counts it cannot trust", () => {
      for (const counts of [
        undefined,
        [6],
        [2, 2],
        [3, 0, 3],
        [7, -1],
        [2.5, 3.5],
      ]) {
        expect(
          getGroupSplit({ rowCount: 6, submissionRowCounts: counts }),
        ).toEqual({
          index: 3,
          firstRowCounts: undefined,
          secondRowCounts: undefined,
        });
      }
    });

    test("a single oversized row is posted anyway (cannot be split)", async () => {
      process.env["TELEMETRY_WRITER_MAX_BODY_BYTES"] = "50";
      const { post, calls } = makePost([{ statusCode: 200 }]);
      const transport: FanInInsertTransport =
        createTelemetryWriterTransport(post);

      await transport(TARGET, [{ huge: "x".repeat(200) }], {
        dedupToken: "t",
        clickhouseSettings: undefined,
      });

      expect(calls).toHaveLength(1);
      expect(calls[0]!.body["dedupToken"]).toBe("t");
    });

    test("no split below the cap — token and rows pass through untouched", async () => {
      const { post, calls } = makePost([{ statusCode: 200 }]);
      const transport: FanInInsertTransport =
        createTelemetryWriterTransport(post);

      await transport(TARGET, [{ a: 1 }], {
        dedupToken: "plain-token",
        clickhouseSettings: undefined,
      });

      expect(calls).toHaveLength(1);
      expect(calls[0]!.body["dedupToken"]).toBe("plain-token");
    });

    test("oversized batch splits without calling JSON.stringify on discarded full or intermediate batches", async () => {
      process.env["TELEMETRY_WRITER_MAX_BODY_BYTES"] = "500";
      const capturedPosts: Array<Buffer> = [];
      jest.spyOn(API, "post").mockImplementation((async (opts: {
        data?: unknown;
      }) => {
        capturedPosts.push(opts.data as Buffer);
        return new HTTPResponse<JSONObject>(200, { ok: true }, {});
      }) as typeof API.post);

      process.env["TELEMETRY_WRITER_COMPRESS"] = "false";
      const stringifySpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        JSON,
        "stringify",
      );

      // 16 rows × ~160 bytes = ~2.6 KB -> splits into 8 × 2-row leaves (~380 B each).
      const rows: Array<JSONObject> = [];
      for (let i: number = 0; i < 16; i++) {
        rows.push({ idx: i, message: `payload-${i}-${"x".repeat(130)}` });
      }

      const transport: FanInInsertTransport = createTelemetryWriterTransport();
      await transport(TARGET, rows, {
        dedupToken: "big-batch",
        clickhouseSettings: undefined,
      });

      expect(capturedPosts).toHaveLength(8);
      /*
       * Every leaf serialized exactly ONCE; ZERO discarded JSON.stringify
       * calls on the 16-row, 8-row, or 4-row parent slices (previously 15 calls).
       */
      expect(stringifySpy).toHaveBeenCalledTimes(8);
      for (const call of stringifySpy.mock.calls) {
        const arg: JSONObject = call[0] as JSONObject;
        expect((arg["rows"] as Array<JSONObject>).length).toBe(2);
      }

      const allRows: Array<JSONObject> = capturedPosts.flatMap(
        (buf: Buffer) => {
          expect(buf.byteLength).toBeLessThanOrEqual(500);
          return (JSON.parse(buf.toString("utf8")) as JSONObject)[
            "rows"
          ] as Array<JSONObject>;
        },
      );
      expect(allRows).toEqual(rows);
    });

    test("heavy UTF-8/escaping boundary fallback still guarantees every posted chunk fits maxBodyBytes", async () => {
      // Lower bound for quotes/newlines is 1 byte/char, while JSON escaping doubles them to 2 bytes/char.
      process.env["TELEMETRY_WRITER_MAX_BODY_BYTES"] = "180";
      const results: Array<WriterPostResult> = Array.from({ length: 8 }, () => {
        return { statusCode: 200 };
      });
      const { post, calls } = makePost(results);
      const transport: FanInInsertTransport =
        createTelemetryWriterTransport(post);

      const rows: Array<JSONObject> = [
        { s: '"'.repeat(40) },
        { s: "\n".repeat(40) },
        { s: "\\".repeat(40) },
        { s: "😀".repeat(20) },
      ];

      await transport(TARGET, rows, {
        dedupToken: "esc",
        clickhouseSettings: undefined,
      });

      expect(calls.length).toBeGreaterThan(1);
      for (const call of calls) {
        expect(
          Buffer.byteLength(JSON.stringify(call.body), "utf8"),
        ).toBeLessThanOrEqual(180);
      }
      expect(
        calls.flatMap((call: PostCall) => {
          return call.body["rows"] as Array<JSONObject>;
        }),
      ).toEqual(rows);
    });

    test("estimateMinRowJsonBytes is always a strict lower bound of actual UTF-8 JSON bytes", () => {
      const samples: Array<JSONObject> = [
        {},
        { a: 0, b: -1, c: 123456, d: true, e: false, f: null },
        { omitted: undefined, kept: "hello" } as unknown as JSONObject,
        {
          nested: {
            arr: [1, "two", null, { deep: [true, false, '😀\n"\\'] }],
          },
        },
        { when: new Date("2026-11-29T00:00:00.000Z") } as unknown as JSONObject,
        {
          custom: {
            toJSON: (): number => {
              return 0;
            },
          },
        } as unknown as JSONObject,
      ];

      for (const row of samples) {
        const actualBytes: number = Buffer.byteLength(
          JSON.stringify(row),
          "utf8",
        );
        const minBytes: number = estimateMinRowJsonBytes(row);
        expect(minBytes).toBeLessThanOrEqual(actualBytes);
        expect(minBytes).toBeGreaterThan(0);
      }
    });
  });

  describe("default gzip compression", () => {
    test("TELEMETRY_WRITER_COMPRESS defaults to true and can be disabled with false or 0", () => {
      delete process.env["TELEMETRY_WRITER_COMPRESS"];
      expect(isTelemetryWriterCompressionEnabled()).toBe(true);

      process.env["TELEMETRY_WRITER_COMPRESS"] = "true";
      expect(isTelemetryWriterCompressionEnabled()).toBe(true);

      process.env["TELEMETRY_WRITER_COMPRESS"] = "false";
      expect(isTelemetryWriterCompressionEnabled()).toBe(false);

      process.env["TELEMETRY_WRITER_COMPRESS"] = " FALSE ";
      expect(isTelemetryWriterCompressionEnabled()).toBe(false);

      process.env["TELEMETRY_WRITER_COMPRESS"] = "0";
      expect(isTelemetryWriterCompressionEnabled()).toBe(false);
    });

    test("default transport gzips large payloads without TELEMETRY_WRITER_COMPRESS set, and honors false override", async () => {
      const capturedPosts: Array<{
        data: Buffer;
        headers: Record<string, string> | undefined;
      }> = [];

      jest.spyOn(API, "post").mockImplementation((async (opts: {
        data?: unknown;
        headers?: Record<string, string>;
      }) => {
        capturedPosts.push({
          data: opts.data as Buffer,
          headers: opts.headers,
        });
        return new HTTPResponse<JSONObject>(200, { ok: true }, {});
      }) as typeof API.post);

      const transport: FanInInsertTransport = createTelemetryWriterTransport();
      const largeRows: Array<JSONObject> = [
        { body: "a".repeat(5000) },
        { body: "b".repeat(5000) },
      ];

      // Default (env unset): gzipped!
      await transport(TARGET, largeRows, {
        dedupToken: "gz-default",
        clickhouseSettings: undefined,
      });

      expect(capturedPosts).toHaveLength(1);
      expect(capturedPosts[0]!.headers?.["Content-Encoding"]).toBe("gzip");
      expect(capturedPosts[0]!.data.byteLength).toBeLessThan(1000);
      expect(
        (
          JSON.parse(
            zlib.gunzipSync(capturedPosts[0]!.data).toString("utf8"),
          ) as JSONObject
        )["rows"],
      ).toEqual(largeRows);

      // Override TELEMETRY_WRITER_COMPRESS=false: plain JSON!
      process.env["TELEMETRY_WRITER_COMPRESS"] = "false";
      await transport(TARGET, largeRows, {
        dedupToken: "gz-off",
        clickhouseSettings: undefined,
      });

      expect(capturedPosts).toHaveLength(2);
      expect(capturedPosts[1]!.headers?.["Content-Encoding"]).toBeUndefined();
      expect(capturedPosts[1]!.data.byteLength).toBeGreaterThan(10000);
    });
  });
});
