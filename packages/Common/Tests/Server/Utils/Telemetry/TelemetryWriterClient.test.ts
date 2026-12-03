import {
  FanInInsertTarget,
  FanInInsertTransport,
  TransientInsertError,
} from "../../../../Server/Utils/Telemetry/TelemetryFanInWriter";
import {
  TELEMETRY_WRITER_INSERT_ROUTE,
  TELEMETRY_WRITER_NDJSON_CONTENT_TYPE,
  TELEMETRY_WRITER_NDJSON_RETRY_AFTER_MS,
  WriterPostFn,
  WriterPostResult,
  WriterSendArgs,
  WriterSendFn,
  createTelemetryWriterTransport,
  encodeWriterNdjsonHeader,
  estimateMinRowJsonBytes,
  getGroupSplit,
  getTelemetryWriterRequestTimeoutMs,
  getTelemetryWriterUrl,
  isTelemetryWriterCompressionEnabled,
  isTelemetryWriterForwardingEnabled,
  isTelemetryWriterNdjsonEnabled,
} from "../../../../Server/Utils/Telemetry/TelemetryWriterClient";
import {
  TelemetryWriterLinesInsertRequest,
  parseWriterNdjsonInsertRequest,
} from "../../../../Server/Utils/Telemetry/TelemetryWriterServer";
import JsonEachRowBody from "../../../../Server/Utils/AnalyticsDatabase/JsonEachRowBody";
import JsonCompactEachRowBody, {
  InsertLines,
  JsonCompactEachRowLines,
  isJsonCompactEachRowLines,
} from "../../../../Server/Utils/AnalyticsDatabase/JsonCompactEachRowBody";
import SecurityDataArrivals from "../../../../Server/Utils/SecurityEvent/SecurityDataArrivals";
import logger from "../../../../Server/Utils/Logger";
import { seededRandom } from "../../../Helpers/SeededRandom";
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
  const savedNdjson: string | undefined =
    process.env["TELEMETRY_WRITER_NDJSON"];

  beforeEach(() => {
    process.env["TELEMETRY_WRITER_URL"] = "http://telemetry-writer:3002";
    delete process.env["TELEMETRY_WRITER_REQUEST_TIMEOUT_MS"];
    delete process.env["TELEMETRY_WRITER_MAX_BODY_BYTES"];
    delete process.env["TELEMETRY_WRITER_COMPRESS"];
    delete process.env["TELEMETRY_WRITER_NDJSON"];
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
    if (savedNdjson === undefined) {
      delete process.env["TELEMETRY_WRITER_NDJSON"];
    } else {
      process.env["TELEMETRY_WRITER_NDJSON"] = savedNdjson;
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

  /*
   * The writer tier inserts the lines a worker posts without reading them:
   * the worker stamps their projects for the security pipeline's crons
   * (SecurityDataArrivals, #12148) - once the writer has stored all of them,
   * never for rows it refused.
   */
  describe("the security pipeline's arrival stamps", () => {
    const LOGS: FanInInsertTarget = {
      model: { tableName: "LogItemV3" },
      insertJsonRows: async (): Promise<void> => {
        throw new Error("the remote transport must never insert directly");
      },
    };

    function stampsInto(happened: Array<string>): Array<Array<unknown>> {
      const stamps: Array<Array<unknown>> = [];

      jest
        .spyOn(SecurityDataArrivals, "recordRows")
        .mockImplementation((...args: Array<unknown>): void => {
          happened.push("stamp");
          stamps.push(args);
        });

      return stamps;
    }

    test("rows the writer stored stamp their projects, after it said so", async () => {
      const happened: Array<string> = [];
      const stamps: Array<Array<unknown>> = stampsInto(happened);
      const { post } = makePost([{ statusCode: 200 }]);
      const transport: FanInInsertTransport = createTelemetryWriterTransport(
        async (args: PostCall): Promise<WriterPostResult> => {
          happened.push("post");
          return post(args);
        },
      );
      const rows: Array<JSONObject> = [
        { projectId: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa" },
        { projectId: "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb" },
      ];

      await transport(LOGS, rows, {
        dedupToken: "t",
        clickhouseSettings: undefined,
      });

      expect(happened).toEqual(["post", "stamp"]);
      expect(stamps).toEqual([["LogItemV3", rows]]);
    });

    test("a group split over several posts is stamped once, after the last", async () => {
      process.env["TELEMETRY_WRITER_MAX_BODY_BYTES"] = "90";
      const happened: Array<string> = [];
      const stamps: Array<Array<unknown>> = stampsInto(happened);
      const { post } = makePost([{ statusCode: 200 }, { statusCode: 200 }]);
      const transport: FanInInsertTransport = createTelemetryWriterTransport(
        async (args: PostCall): Promise<WriterPostResult> => {
          happened.push("post");
          return post(args);
        },
      );
      const rows: Array<JSONObject> = [{ a: 1 }, { a: 2 }, { a: 3 }, { a: 4 }];

      await transport(LOGS, rows, {
        dedupToken: "job-1:LogTable:0",
        clickhouseSettings: undefined,
      });

      expect(happened).toEqual(["post", "post", "stamp"]);
      expect(stamps).toEqual([["LogItemV3", rows]]);
    });

    test("rows the writer refused, or could not be reached for, stamp nothing", async () => {
      const happened: Array<string> = [];
      stampsInto(happened);

      for (const statusCode of [503, 500]) {
        const { post } = makePost([{ statusCode, errorMessage: "nope" }]);

        await expect(
          createTelemetryWriterTransport(post)(LOGS, [{ a: 1 }], {
            dedupToken: "t",
            clickhouseSettings: undefined,
          }),
        ).rejects.toBeInstanceOf(Error);
      }

      expect(happened).toEqual([]);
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
      // The JSON envelope, as TELEMETRY_WRITER_NDJSON=false posts it.
      process.env["TELEMETRY_WRITER_NDJSON"] = "false";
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
      // The JSON envelope, as TELEMETRY_WRITER_NDJSON=false posts it.
      process.env["TELEMETRY_WRITER_NDJSON"] = "false";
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

  /*
   * -------------------------------------------------------------------------
   * ROWS POSTED AS NDJSON (#12220): a first line the writer reads, then the
   * rows as the lines ClickHouse gets, which the writer passes on unread.
   * -------------------------------------------------------------------------
   */
  describe("NDJSON (#12220)", () => {
    const URL_OF_INSERT: string = `http://telemetry-writer:3002${TELEMETRY_WRITER_INSERT_ROUTE}`;

    function makeSend(results: Array<number | WriterPostResult>): {
      send: WriterSendFn;
      sent: Array<WriterSendArgs>;
    } {
      const sent: Array<WriterSendArgs> = [];
      const send: WriterSendFn = async (
        args: WriterSendArgs,
      ): Promise<WriterPostResult> => {
        sent.push(args);
        const result: number | WriterPostResult | undefined = results.shift();
        if (result === undefined) {
          throw new Error("no scripted result left");
        }
        return typeof result === "number" ? { statusCode: result } : result;
      };
      return { send, sent };
    }

    // What the writer reads of an NDJSON post (TelemetryWriterServer).
    function readNdjson(
      call: WriterSendArgs,
    ): TelemetryWriterLinesInsertRequest {
      expect(call.contentType).toBe(TELEMETRY_WRITER_NDJSON_CONTENT_TYPE);
      const parsed: TelemetryWriterLinesInsertRequest | { error: string } =
        parseWriterNdjsonInsertRequest(call.body);
      if ("error" in parsed) {
        throw new Error(parsed.error);
      }
      return parsed;
    }

    function readEnvelope(call: WriterSendArgs): JSONObject {
      expect(call.contentType).toBe("application/json");
      return JSON.parse(call.body.toString("utf8")) as JSONObject;
    }

    function linesBytes(call: WriterSendArgs): Buffer {
      return Buffer.concat(readNdjson(call).lines.chunks);
    }

    function encoded(rows: Array<JSONObject>): Buffer {
      return Buffer.concat(JsonEachRowBody.encode(rows));
    }

    function awkwardRows(): Array<JSONObject> {
      const protoKey: JSONObject = {};
      Object.defineProperty(protoKey, "__proto__", {
        value: "kept",
        enumerable: true,
        writable: true,
        configurable: true,
      });

      return [
        { body: "naïve café 日本語 🚀", 10: "ten", 2: "two", a: 1 },
        {
          // The line separator (written so: a formatter unescapes it).
          body: `quotes " \\ and\nline${String.fromCharCode(0x2028)}breaks`,
          zero: -0,
          big: 1e21,
        },
        {
          body: `${String.fromCharCode(0xd800)} lone ${String.fromCharCode(0xdfff)}`,
          when: new Date(0),
        } as unknown as JSONObject,
        {
          custom: {
            toJSON: (): JSONObject => {
              return { by: "toJSON" };
            },
          },
          gone: undefined,
        } as unknown as JSONObject,
        { attributes: protoKey, list: [1, null, "x", { deep: [] }] },
        {},
      ];
    }

    function sizedRows(count: number, bytes: number = 130): Array<JSONObject> {
      const rows: Array<JSONObject> = [];
      for (let i: number = 0; i < count; i++) {
        rows.push({ idx: i, message: `payload-${i}-${"x".repeat(bytes)}` });
      }
      return rows;
    }

    test("TELEMETRY_WRITER_NDJSON is on by default; false or 0 turns it off", () => {
      delete process.env["TELEMETRY_WRITER_NDJSON"];
      expect(isTelemetryWriterNdjsonEnabled()).toBe(true);

      process.env["TELEMETRY_WRITER_NDJSON"] = "true";
      expect(isTelemetryWriterNdjsonEnabled()).toBe(true);

      process.env["TELEMETRY_WRITER_NDJSON"] = " FALSE ";
      expect(isTelemetryWriterNdjsonEnabled()).toBe(false);

      process.env["TELEMETRY_WRITER_NDJSON"] = "0";
      expect(isTelemetryWriterNdjsonEnabled()).toBe(false);
    });

    test("posts a first line naming the table, token, count and settings, then the rows as the lines ClickHouse gets", async () => {
      const { send, sent } = makeSend([200]);
      const transport: FanInInsertTransport = createTelemetryWriterTransport(
        undefined,
        { send },
      );
      const rows: Array<JSONObject> = [{ a: 1 }, { b: "日本" }];

      await transport(TARGET, rows, {
        dedupToken: "job-1:LogTable:0",
        clickhouseSettings: { async_insert: 1, wait_for_async_insert: 1 },
      });

      expect(sent).toHaveLength(1);
      expect(sent[0]!.url).toBe(URL_OF_INSERT);
      expect(sent[0]!.tableName).toBe("LogTable");
      expect(sent[0]!.timeoutMs).toBe(90_000);
      expect(sent[0]!.contentType).toBe("application/x-ndjson");
      expect(sent[0]!.body.toString("utf8")).toBe(
        '{"tableName":"LogTable","dedupToken":"job-1:LogTable:0","rowCount":2,"clickhouseSettings":{"async_insert":1,"wait_for_async_insert":1}}\n' +
          '{"a":1}\n{"b":"日本"}\n',
      );

      const read: TelemetryWriterLinesInsertRequest = readNdjson(sent[0]!);
      expect(read.tableName).toBe("LogTable");
      expect(read.dedupToken).toBe("job-1:LogTable:0");
      expect(read.clickhouseSettings).toEqual({
        async_insert: 1,
        wait_for_async_insert: 1,
      });
      expect(read.lines.rowCount).toBe(2);
    });

    test("no settings, no settings in the first line", () => {
      expect(
        encodeWriterNdjsonHeader({
          tableName: "LogTable",
          dedupToken: "t",
          rowCount: 3,
          clickhouseSettings: undefined,
        }).toString("utf8"),
      ).toBe('{"tableName":"LogTable","dedupToken":"t","rowCount":3}\n');
    });

    test("the lines the writer inserts are, byte for byte, what it inserted for the envelope", async () => {
      const random: () => number = seededRandom(12220);
      const rows: Array<JSONObject> = [...awkwardRows()];
      for (let i: number = 0; i < 500; i++) {
        rows.push({
          idx: i,
          text: ["plain", "日本語", "🚀", '" \\ \n', "\ud800"][
            Math.floor(random() * 5)
          ]!.repeat(1 + Math.floor(random() * 50)),
          ratio: random(),
          nested: { list: [random() < 0.5, null, Math.floor(random() * 1e9)] },
        });
      }

      const ndjson: { send: WriterSendFn; sent: Array<WriterSendArgs> } =
        makeSend([200]);
      await createTelemetryWriterTransport(undefined, { send: ndjson.send })(
        TARGET,
        rows,
        { dedupToken: "t", clickhouseSettings: undefined },
      );

      process.env["TELEMETRY_WRITER_NDJSON"] = "false";
      const envelope: { send: WriterSendFn; sent: Array<WriterSendArgs> } =
        makeSend([200]);
      await createTelemetryWriterTransport(undefined, { send: envelope.send })(
        TARGET,
        rows,
        { dedupToken: "t", clickhouseSettings: undefined },
      );

      // The writer before: JSON.parse of the envelope, its rows written again.
      const rowsTheWriterParsed: Array<JSONObject> = readEnvelope(
        envelope.sent[0]!,
      )["rows"] as Array<JSONObject>;
      const before: Buffer = encoded(rowsTheWriterParsed);

      expect(ndjson.sent).toHaveLength(1);
      expect(linesBytes(ndjson.sent[0]!).equals(before)).toBe(true);
      expect(linesBytes(ndjson.sent[0]!).equals(encoded(rows))).toBe(true);
    });

    test("every row is written once, split or not; nothing is parsed", async () => {
      process.env["TELEMETRY_WRITER_MAX_BODY_BYTES"] = "500";
      const { send, sent } = makeSend(new Array(8).fill(200));
      const transport: FanInInsertTransport = createTelemetryWriterTransport(
        undefined,
        { send },
      );
      const rows: Array<JSONObject> = sizedRows(16);
      const stringifySpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        JSON,
        "stringify",
      );
      const parseSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(JSON, "parse");

      await transport(TARGET, rows, {
        dedupToken: "big-batch",
        clickhouseSettings: undefined,
      });

      const writtenRows: Array<unknown> = stringifySpy.mock.calls
        .map((call: Array<unknown>) => {
          return call[0];
        })
        .filter((value: unknown) => {
          return rows.includes(value as JSONObject);
        });
      const others: Array<unknown> = stringifySpy.mock.calls
        .map((call: Array<unknown>) => {
          return call[0];
        })
        .filter((value: unknown) => {
          return !rows.includes(value as JSONObject);
        });

      const parseCalls: number = parseSpy.mock.calls.length;
      stringifySpy.mockRestore();
      parseSpy.mockRestore();

      expect(writtenRows).toHaveLength(16);
      expect(new Set(writtenRows).size).toBe(16);
      // The rest: first lines, never rows.
      for (const other of others) {
        expect(Object.keys(other as JSONObject)).toContain("rowCount");
      }
      expect(parseCalls).toBe(0);
      expect(sent).toHaveLength(8);
    });

    test("a group past the cap is split between its submissions, under derived tokens, every post within the cap", async () => {
      process.env["TELEMETRY_WRITER_MAX_BODY_BYTES"] = "800";
      const { send, sent } = makeSend([200, 200, 200, 200]);
      const transport: FanInInsertTransport = createTelemetryWriterTransport(
        undefined,
        { send },
      );
      const rows: Array<JSONObject> = sizedRows(16);

      await transport(TARGET, rows, {
        dedupToken: "t",
        clickhouseSettings: { async_insert: 1 },
        submissionRowCounts: [4, 4, 4, 4],
      });

      expect(
        sent.map((call: WriterSendArgs) => {
          const read: TelemetryWriterLinesInsertRequest = readNdjson(call);
          expect(call.body.byteLength).toBeLessThanOrEqual(800);
          expect(read.clickhouseSettings).toEqual({ async_insert: 1 });
          return [read.dedupToken, read.lines.rowCount];
        }),
      ).toEqual([
        ["t#0#0", 4],
        ["t#0#1", 4],
        ["t#1#0", 4],
        ["t#1#1", 4],
      ]);
      expect(
        Buffer.concat(
          sent.map((call: WriterSendArgs) => {
            return linesBytes(call);
          }),
        ).equals(encoded(rows)),
      ).toBe(true);
    });

    test("an uneven group is split where getGroupSplit splits the envelope", async () => {
      // 12 rows of 163 to 165 bytes: 2,016 bytes posted whole, 1,198 the first 7.
      process.env["TELEMETRY_WRITER_MAX_BODY_BYTES"] = "1100";
      const counts: Array<number> = [1, 6, 2, 3];
      const { send, sent } = makeSend(new Array(8).fill(200));
      const rows: Array<JSONObject> = sizedRows(12);

      await createTelemetryWriterTransport(undefined, { send })(TARGET, rows, {
        dedupToken: "t",
        clickhouseSettings: undefined,
        submissionRowCounts: counts,
      });

      // At the end of the submission nearest the middle: after the 7th row.
      expect(
        getGroupSplit({ rowCount: 12, submissionRowCounts: counts }),
      ).toEqual({ index: 7, firstRowCounts: [1, 6], secondRowCounts: [2, 3] });
      expect(
        sent.map((call: WriterSendArgs) => {
          return readNdjson(call).lines.rowCount;
        }),
      ).toEqual([1, 6, 5]);
      expect(
        sent.map((call: WriterSendArgs) => {
          return readNdjson(call).dedupToken;
        }),
      ).toEqual(["t#0#0", "t#0#1", "t#1"]);
    });

    test("a single row past the cap is posted anyway", async () => {
      process.env["TELEMETRY_WRITER_MAX_BODY_BYTES"] = "50";
      const { send, sent } = makeSend([200]);

      await createTelemetryWriterTransport(undefined, { send })(
        TARGET,
        [{ huge: "x".repeat(200) }],
        { dedupToken: "t", clickhouseSettings: undefined },
      );

      expect(sent).toHaveLength(1);
      expect(readNdjson(sent[0]!).dedupToken).toBe("t");
    });

    test("a writer that refuses NDJSON gets the same rows as the envelope, and every group as the envelope until the pause is over", async () => {
      const warn: ReturnType<typeof jest.spyOn> = jest
        .spyOn(logger, "warn")
        .mockImplementation(() => {
          return undefined;
        });
      const clock: { nowMs: number } = { nowMs: 1_000_000 };
      const { send, sent } = makeSend([
        { statusCode: 400, errorMessage: "entity.parse.failed" },
        200,
        200,
        200,
        200,
      ]);
      const transport: FanInInsertTransport = createTelemetryWriterTransport(
        undefined,
        {
          send,
          now: (): number => {
            return clock.nowMs;
          },
        },
      );
      const rows: Array<JSONObject> = awkwardRows();

      await transport(TARGET, rows, {
        dedupToken: "first",
        clickhouseSettings: { async_insert: 1 },
      });

      expect(sent).toHaveLength(2);
      expect(readNdjson(sent[0]!).dedupToken).toBe("first");
      expect(readEnvelope(sent[1]!)).toEqual({
        tableName: "LogTable",
        rows: JSON.parse(JSON.stringify(rows)),
        dedupToken: "first",
        clickhouseSettings: { async_insert: 1 },
      });
      expect(warn).toHaveBeenCalledTimes(1);
      expect(String(warn.mock.calls[0]![0])).toContain("older writer");

      // Within the pause: the envelope, straight away.
      clock.nowMs += TELEMETRY_WRITER_NDJSON_RETRY_AFTER_MS - 1;
      await transport(TARGET, [{ a: 1 }], {
        dedupToken: "second",
        clickhouseSettings: undefined,
      });
      expect(sent).toHaveLength(3);
      expect(readEnvelope(sent[2]!)["dedupToken"]).toBe("second");

      // Over: NDJSON again.
      clock.nowMs += 1;
      await transport(TARGET, [{ a: 1 }], {
        dedupToken: "third",
        clickhouseSettings: undefined,
      });
      expect(sent).toHaveLength(4);
      expect(readNdjson(sent[3]!).dedupToken).toBe("third");
    });

    test("415 is a refusal of NDJSON too", async () => {
      jest.spyOn(logger, "warn").mockImplementation(() => {
        return undefined;
      });
      const { send, sent } = makeSend([415, 200]);

      await createTelemetryWriterTransport(undefined, { send })(
        TARGET,
        [{ a: 1 }],
        { dedupToken: "t", clickhouseSettings: undefined },
      );

      expect(
        sent.map((call: WriterSendArgs) => {
          return call.contentType;
        }),
      ).toEqual(["application/x-ndjson", "application/json"]);
    });

    test("any other answer is the insert's, as for the envelope: no envelope sent, no pause", async () => {
      const { send, sent } = makeSend([
        { statusCode: 503, errorMessage: "overloaded" },
        { statusCode: 413, errorMessage: "too large" },
        { statusCode: 500, errorMessage: "Cannot parse input" },
        200,
      ]);
      const transport: FanInInsertTransport = createTelemetryWriterTransport(
        undefined,
        { send },
      );
      const post: () => Promise<void> = (): Promise<void> => {
        return transport(TARGET, [{ a: 1 }], {
          dedupToken: "t",
          clickhouseSettings: undefined,
        });
      };

      await expect(post()).rejects.toBeInstanceOf(TransientInsertError);
      const tooLarge: unknown = await post().catch((err: unknown) => {
        return err;
      });
      expect(tooLarge).toBeInstanceOf(Error);
      expect(tooLarge).not.toBeInstanceOf(TransientInsertError);
      await expect(post()).rejects.toThrow("Cannot parse input");
      await post();

      expect(
        sent.map((call: WriterSendArgs) => {
          return call.contentType;
        }),
      ).toEqual(new Array(4).fill("application/x-ndjson"));
    });

    test("the envelope refused after NDJSON was fails as the envelope fails", async () => {
      jest.spyOn(logger, "warn").mockImplementation(() => {
        return undefined;
      });
      const { send, sent } = makeSend([
        400,
        { statusCode: 400, errorMessage: "bad" },
      ]);

      await expect(
        createTelemetryWriterTransport(undefined, { send })(
          TARGET,
          [{ a: 1 }],
          {
            dedupToken: "t",
            clickhouseSettings: undefined,
          },
        ),
      ).rejects.toThrow("returned status 400: bad");
      expect(sent).toHaveLength(2);
    });

    test("refused partway through a split group, the rest go as the envelope, each half under its own token", async () => {
      jest.spyOn(logger, "warn").mockImplementation(() => {
        return undefined;
      });
      process.env["TELEMETRY_WRITER_MAX_BODY_BYTES"] = "1000";
      const rows: Array<JSONObject> = sizedRows(8);

      // The second half refused.
      const late: { send: WriterSendFn; sent: Array<WriterSendArgs> } =
        makeSend([200, 400, 200]);
      await createTelemetryWriterTransport(undefined, { send: late.send })(
        TARGET,
        rows,
        { dedupToken: "t", clickhouseSettings: undefined },
      );
      expect(
        late.sent.map((call: WriterSendArgs) => {
          return [
            call.contentType,
            call.contentType === "application/json"
              ? readEnvelope(call)["dedupToken"]
              : readNdjson(call).dedupToken,
          ];
        }),
      ).toEqual([
        ["application/x-ndjson", "t#0"],
        ["application/x-ndjson", "t#1"],
        ["application/json", "t#1"],
      ]);
      expect(
        Buffer.concat([
          linesBytes(late.sent[0]!),
          encoded(readEnvelope(late.sent[2]!)["rows"] as Array<JSONObject>),
        ]).equals(encoded(rows)),
      ).toBe(true);

      // The first half refused: the second goes as the envelope, unasked.
      const early: { send: WriterSendFn; sent: Array<WriterSendArgs> } =
        makeSend([400, 200, 200]);
      await createTelemetryWriterTransport(undefined, { send: early.send })(
        TARGET,
        rows,
        { dedupToken: "t", clickhouseSettings: undefined },
      );
      expect(
        early.sent.map((call: WriterSendArgs) => {
          return [
            call.contentType,
            call.contentType === "application/json"
              ? readEnvelope(call)["dedupToken"]
              : readNdjson(call).dedupToken,
          ];
        }),
      ).toEqual([
        ["application/x-ndjson", "t#0"],
        ["application/json", "t#0"],
        ["application/json", "t#1"],
      ]);
    });

    test("a row JSON.stringify writes as no object goes in the envelope, for the writer to answer as ever, and NDJSON is not paused", async () => {
      const { send, sent } = makeSend([400, 200]);
      const transport: FanInInsertTransport = createTelemetryWriterTransport(
        undefined,
        { send },
      );

      await expect(
        transport(
          TARGET,
          [
            { a: 1 },
            {
              toJSON: (): string => {
                return "text";
              },
            } as unknown as JSONObject,
          ],
          { dedupToken: "odd", clickhouseSettings: undefined },
        ),
      ).rejects.toThrow("returned status 400");
      await transport(TARGET, [{ a: 1 }], {
        dedupToken: "next",
        clickhouseSettings: undefined,
      });

      expect(
        sent.map((call: WriterSendArgs) => {
          return call.contentType;
        }),
      ).toEqual(["application/json", "application/x-ndjson"]);
    });

    test("TELEMETRY_WRITER_NDJSON=false posts the envelope, as every worker did before", async () => {
      process.env["TELEMETRY_WRITER_NDJSON"] = "false";
      const { send, sent } = makeSend([200]);

      await createTelemetryWriterTransport(undefined, { send })(
        TARGET,
        [{ a: 1 }, { a: 2 }],
        { dedupToken: "t", clickhouseSettings: { async_insert: 1 } },
      );

      expect(sent).toHaveLength(1);
      expect(readEnvelope(sent[0]!)).toEqual({
        tableName: "LogTable",
        rows: [{ a: 1 }, { a: 2 }],
        dedupToken: "t",
        clickhouseSettings: { async_insert: 1 },
      });
    });

    test("an envelope post function is handed the envelope", async () => {
      const { post, calls } = makePost([{ statusCode: 200 }]);
      const { send, sent } = makeSend([]);

      await createTelemetryWriterTransport(post, { send })(TARGET, [{ a: 1 }], {
        dedupToken: "t",
        clickhouseSettings: undefined,
      });

      expect(sent).toHaveLength(0);
      expect(calls[0]!.body["rows"]).toEqual([{ a: 1 }]);
    });

    test("the default transport sends NDJSON's Content-Type, gzipped past 4 KB", async () => {
      const captured: Array<{
        data: Buffer;
        headers: Record<string, string> | undefined;
      }> = [];
      jest.spyOn(API, "post").mockImplementation((async (opts: {
        data?: unknown;
        headers?: Record<string, string>;
      }) => {
        captured.push({ data: opts.data as Buffer, headers: opts.headers });
        return new HTTPResponse<JSONObject>(200, { ok: true }, {});
      }) as typeof API.post);

      const transport: FanInInsertTransport = createTelemetryWriterTransport();
      const large: Array<JSONObject> = [
        { body: "a".repeat(5000) },
        { body: "b".repeat(5000) },
      ];

      await transport(TARGET, large, {
        dedupToken: "gz",
        clickhouseSettings: undefined,
      });
      await transport(TARGET, [{ a: 1 }], {
        dedupToken: "small",
        clickhouseSettings: undefined,
      });

      expect(captured).toHaveLength(2);
      expect(captured[0]!.headers?.["Content-Type"]).toBe(
        "application/x-ndjson",
      );
      expect(captured[0]!.headers?.["Content-Encoding"]).toBe("gzip");
      expect(captured[0]!.data.byteLength).toBeLessThan(1000);
      expect(
        zlib.gunzipSync(captured[0]!.data).equals(
          Buffer.concat([
            encodeWriterNdjsonHeader({
              tableName: "LogTable",
              dedupToken: "gz",
              rowCount: 2,
              clickhouseSettings: undefined,
            }),
            encoded(large),
          ]),
        ),
      ).toBe(true);

      expect(captured[1]!.headers?.["Content-Type"]).toBe(
        "application/x-ndjson",
      );
      expect(captured[1]!.headers?.["Content-Encoding"]).toBeUndefined();
      expect(captured[1]!.data.toString("utf8")).toBe(
        '{"tableName":"LogTable","dedupToken":"small","rowCount":1}\n{"a":1}\n',
      );
    });

    /*
     * -----------------------------------------------------------------------
     * WITH THE COLUMNS NAMED ONCE (#12225).
     *
     * A target that writes its rows so (encodeJsonCompactLines) has them
     * posted with a first line naming their format, a line naming the
     * columns, then each row's values. A writer that refuses them - one
     * older than this, or one with compact inserts off - gets the same rows
     * as JSONEachRow lines, and every group so for the pause; one older
     * still, the envelope after that.
     * -----------------------------------------------------------------------
     */
    describe("rows with their columns named once (#12225)", () => {
      const NAMES: Array<string> = [
        "idx",
        "message",
        "a",
        "b",
        "body",
        "spare",
      ];

      // A table whose rows go under its model's names, as the service's do.
      const COMPACT_TARGET: FanInInsertTarget = {
        model: { tableName: "LogTable" },
        insertJsonRows: async (): Promise<void> => {
          throw new Error("the remote transport must never insert directly");
        },
        encodeJsonCompactLines: (
          rows: ReadonlyArray<JSONObject>,
        ): JsonCompactEachRowLines | null => {
          return JsonCompactEachRowBody.encodeUnderNames(rows, NAMES, () => {
            return true;
          });
        },
      };

      const compactHeader: (data: {
        dedupToken: string;
        rowCount: number;
      }) => string = (data: {
        dedupToken: string;
        rowCount: number;
      }): string => {
        return encodeWriterNdjsonHeader({
          tableName: "LogTable",
          dedupToken: data.dedupToken,
          rowCount: data.rowCount,
          clickhouseSettings: undefined,
          format: "JSONCompactEachRowWithNames",
        }).toString("utf8");
      };

      // What a writer that takes them reads of a compact post.
      function readCompact(call: WriterSendArgs): {
        dedupToken: string;
        lines: JsonCompactEachRowLines;
      } {
        expect(call.contentType).toBe(TELEMETRY_WRITER_NDJSON_CONTENT_TYPE);
        const parsed: TelemetryWriterLinesInsertRequest | { error: string } =
          parseWriterNdjsonInsertRequest(call.body, { acceptsCompact: true });
        if ("error" in parsed) {
          throw new Error(parsed.error);
        }
        if (!isJsonCompactEachRowLines(parsed.lines)) {
          throw new Error("not a compact post");
        }
        return { dedupToken: parsed.dedupToken, lines: parsed.lines };
      }

      // Which way each post went: compact, JSONEachRow lines, or the envelope.
      function kindOf(call: WriterSendArgs): string {
        if (call.contentType === "application/json") {
          return "envelope";
        }
        return call.body.toString("utf8").split("\n")[0]!.includes('"format"')
          ? "compact"
          : "lines";
      }

      function tokenOf(call: WriterSendArgs): string {
        return kindOf(call) === "envelope"
          ? (readEnvelope(call)["dedupToken"] as string)
          : (JSON.parse(call.body.toString("utf8").split("\n")[0]!)[
              "dedupToken"
            ] as string);
      }

      // The rows a post carries, as the writer would insert them.
      function rowsPosted(call: WriterSendArgs): Array<JSONObject> {
        const kind: string = kindOf(call);
        if (kind === "envelope") {
          return readEnvelope(call)["rows"] as Array<JSONObject>;
        }
        if (kind === "lines") {
          const lines: InsertLines = readNdjson(call).lines;
          if (isJsonCompactEachRowLines(lines)) {
            throw new Error("a post of JSONEachRow lines was read as compact");
          }
          return JsonEachRowBody.decode(lines);
        }
        return JsonCompactEachRowBody.decode(readCompact(call).lines);
      }

      // A row as the compact insert stores it: a null in each column it lacks.
      function withNulls(row: JSONObject): JSONObject {
        const parsed: JSONObject = JSON.parse(
          JSON.stringify(row),
        ) as JSONObject;
        return Object.fromEntries(
          NAMES.map((name: string) => {
            return [name, parsed[name] ?? null];
          }),
        ) as JSONObject;
      }

      function quietWarnings(): ReturnType<typeof jest.spyOn> {
        return jest.spyOn(logger, "warn").mockImplementation(() => {
          return undefined;
        });
      }

      test("posts a first line naming the format, the names line, then each row's values", async () => {
        const { send, sent } = makeSend([200]);

        await createTelemetryWriterTransport(undefined, { send })(
          COMPACT_TARGET,
          [{ a: 1 }, { b: "日本", a: 2 }],
          {
            dedupToken: "job-1:LogTable:0",
            clickhouseSettings: { async_insert: 1 },
          },
        );

        expect(sent).toHaveLength(1);
        expect(sent[0]!.contentType).toBe("application/x-ndjson");
        expect(sent[0]!.body.toString("utf8")).toBe(
          '{"tableName":"LogTable","dedupToken":"job-1:LogTable:0","rowCount":2,"format":"JSONCompactEachRowWithNames","clickhouseSettings":{"async_insert":1}}\n' +
            '["idx","message","a","b","body","spare"]\n' +
            "[null,null,1,null,null,null]\n" +
            '[null,null,2,"日本",null,null]\n',
        );
      });

      test("the writer reads the post back as the rows, a null in each column a row lacks", async () => {
        const { send, sent } = makeSend([200]);
        const rows: Array<JSONObject> = [...sizedRows(3), ...awkwardRows()];
        const compactRows: Array<JSONObject> = rows.filter(
          (row: JSONObject) => {
            return COMPACT_TARGET.encodeJsonCompactLines!([row]) !== null;
          },
        );

        await createTelemetryWriterTransport(undefined, { send })(
          COMPACT_TARGET,
          compactRows,
          { dedupToken: "t", clickhouseSettings: undefined },
        );

        expect(compactRows.length).toBeGreaterThan(3);
        expect(kindOf(sent[0]!)).toBe("compact");
        expect(readCompact(sent[0]!).lines.rowCount).toBe(compactRows.length);
        expect(rowsPosted(sent[0]!)).toEqual(compactRows.map(withNulls));
      });

      test("a group past the cap is split between its submissions, each post with the names line, every post within the cap", async () => {
        process.env["TELEMETRY_WRITER_MAX_BODY_BYTES"] = "900";
        const { send, sent } = makeSend([200, 200, 200, 200]);
        const rows: Array<JSONObject> = sizedRows(16);

        await createTelemetryWriterTransport(undefined, { send })(
          COMPACT_TARGET,
          rows,
          {
            dedupToken: "t",
            clickhouseSettings: undefined,
            submissionRowCounts: [4, 4, 4, 4],
          },
        );

        expect(
          sent.map((call: WriterSendArgs) => {
            expect(call.body.byteLength).toBeLessThanOrEqual(900);
            const read: { dedupToken: string; lines: JsonCompactEachRowLines } =
              readCompact(call);
            expect(read.lines.names.toString("utf8")).toBe(
              JSON.stringify(NAMES) + "\n",
            );
            return [read.dedupToken, read.lines.rowCount];
          }),
        ).toEqual([
          ["t#0#0", 4],
          ["t#0#1", 4],
          ["t#1#0", 4],
          ["t#1#1", 4],
        ]);
        expect(sent.flatMap(rowsPosted)).toEqual(rows.map(withNulls));
      });

      test("a writer older than this refuses it at the names line: the same rows go as JSONEachRow lines", async () => {
        quietWarnings();
        const posted: Array<WriterSendArgs> = [];

        // The #12220 writer: it reads no format, so it reads the names line as a row.
        const olderWriter: WriterSendFn = async (
          args: WriterSendArgs,
        ): Promise<WriterPostResult> => {
          posted.push(args);
          const body: Buffer = args.body;
          const headerEnd: number = body.indexOf(0x0a);
          const header: JSONObject = JSON.parse(
            body.toString("utf8", 0, headerEnd),
          ) as JSONObject;
          delete header["format"];
          const parsed: TelemetryWriterLinesInsertRequest | { error: string } =
            parseWriterNdjsonInsertRequest(
              Buffer.concat([
                Buffer.from(JSON.stringify(header)),
                body.subarray(headerEnd),
              ]),
            );
          return "error" in parsed
            ? { statusCode: 400, errorMessage: parsed.error }
            : { statusCode: 200 };
        };
        const rows: Array<JSONObject> = sizedRows(5);

        await createTelemetryWriterTransport(undefined, { send: olderWriter })(
          COMPACT_TARGET,
          rows,
          { dedupToken: "t", clickhouseSettings: undefined },
        );

        expect(posted.map(kindOf)).toEqual(["compact", "lines"]);
        expect(tokenOf(posted[1]!)).toBe("t");
        expect(
          Buffer.concat(readNdjson(posted[1]!).lines.chunks).equals(
            encoded(rows),
          ),
        ).toBe(true);
      });

      test("refused, every group goes as JSONEachRow lines until the pause is over, then with its columns named once again", async () => {
        const warn: ReturnType<typeof jest.spyOn> = quietWarnings();
        const clock: { nowMs: number } = { nowMs: 1_000_000 };
        const { send, sent } = makeSend([
          { statusCode: 400, errorMessage: "Row 1 is not a JSON object" },
          200,
          200,
          200,
        ]);
        const transport: FanInInsertTransport = createTelemetryWriterTransport(
          undefined,
          {
            send,
            now: (): number => {
              return clock.nowMs;
            },
          },
        );

        await transport(COMPACT_TARGET, sizedRows(2), {
          dedupToken: "first",
          clickhouseSettings: undefined,
        });
        expect(sent.map(kindOf)).toEqual(["compact", "lines"]);
        expect(warn).toHaveBeenCalledTimes(1);
        expect(String(warn.mock.calls[0]![0])).toContain(
          "posted in JSONCompactEachRowWithNames",
        );

        clock.nowMs += TELEMETRY_WRITER_NDJSON_RETRY_AFTER_MS - 1;
        await transport(COMPACT_TARGET, sizedRows(2), {
          dedupToken: "second",
          clickhouseSettings: undefined,
        });
        expect(sent.map(kindOf)).toEqual(["compact", "lines", "lines"]);

        clock.nowMs += 1;
        await transport(COMPACT_TARGET, sizedRows(2), {
          dedupToken: "third",
          clickhouseSettings: undefined,
        });
        expect(sent.map(kindOf)).toEqual([
          "compact",
          "lines",
          "lines",
          "compact",
        ]);
        expect(sent.map(tokenOf)).toEqual([
          "first",
          "first",
          "second",
          "third",
        ]);
      });

      test("a writer older still: compact refused, then JSONEachRow lines, then the envelope, each pause on its own clock", async () => {
        quietWarnings();
        const clock: { nowMs: number } = { nowMs: 5_000_000 };
        const { send, sent } = makeSend([400, 415, 200, 200, 200]);
        const transport: FanInInsertTransport = createTelemetryWriterTransport(
          undefined,
          {
            send,
            now: (): number => {
              return clock.nowMs;
            },
          },
        );
        const rows: Array<JSONObject> = sizedRows(3);

        await transport(COMPACT_TARGET, rows, {
          dedupToken: "first",
          clickhouseSettings: { async_insert: 1 },
        });
        expect(sent.map(kindOf)).toEqual(["compact", "lines", "envelope"]);
        expect(readEnvelope(sent[2]!)).toEqual({
          tableName: "LogTable",
          rows: JSON.parse(JSON.stringify(rows)),
          dedupToken: "first",
          clickhouseSettings: { async_insert: 1 },
        });

        // Within both pauses: the envelope, straight away.
        clock.nowMs += 1000;
        await transport(COMPACT_TARGET, rows, {
          dedupToken: "second",
          clickhouseSettings: undefined,
        });
        expect(sent.map(kindOf)).toEqual([
          "compact",
          "lines",
          "envelope",
          "envelope",
        ]);

        // Both over: compact again.
        clock.nowMs += TELEMETRY_WRITER_NDJSON_RETRY_AFTER_MS;
        await transport(COMPACT_TARGET, rows, {
          dedupToken: "third",
          clickhouseSettings: undefined,
        });
        expect(kindOf(sent[4]!)).toBe("compact");
      });

      test("any other answer is the insert's: nothing posted again another way, and no pause", async () => {
        const { send, sent } = makeSend([
          { statusCode: 503, errorMessage: "overloaded" },
          { statusCode: 500, errorMessage: "Cannot parse input" },
          200,
        ]);
        const transport: FanInInsertTransport = createTelemetryWriterTransport(
          undefined,
          { send },
        );
        const post: () => Promise<void> = (): Promise<void> => {
          return transport(COMPACT_TARGET, sizedRows(2), {
            dedupToken: "t",
            clickhouseSettings: undefined,
          });
        };

        await expect(post()).rejects.toBeInstanceOf(TransientInsertError);
        await expect(post()).rejects.toThrow("Cannot parse input");
        await post();

        expect(sent.map(kindOf)).toEqual(["compact", "compact", "compact"]);
      });

      test("refused partway through a split group, the rest go as JSONEachRow lines, each half under its own token", async () => {
        quietWarnings();
        process.env["TELEMETRY_WRITER_MAX_BODY_BYTES"] = "1000";
        const rows: Array<JSONObject> = sizedRows(8);
        const { send, sent } = makeSend([200, 400, 200]);

        await createTelemetryWriterTransport(undefined, { send })(
          COMPACT_TARGET,
          rows,
          { dedupToken: "t", clickhouseSettings: undefined },
        );

        expect(
          sent.map((call: WriterSendArgs) => {
            return [kindOf(call), tokenOf(call)];
          }),
        ).toEqual([
          ["compact", "t#0"],
          ["compact", "t#1"],
          ["lines", "t#1"],
        ]);
        expect([...rowsPosted(sent[0]!), ...rowsPosted(sent[2]!)]).toEqual([
          ...rows.slice(0, 4).map(withNulls),
          ...rows.slice(4),
        ]);
      });

      test("rows the target writes as JSONEachRow, or a target that writes no compact lines, go as JSONEachRow lines, and nothing is paused", async () => {
        const { send, sent } = makeSend([200, 200, 200]);
        const transport: FanInInsertTransport = createTelemetryWriterTransport(
          undefined,
          { send },
        );

        // A key the names do not list.
        await transport(COMPACT_TARGET, [{ a: 1 }, { notAColumn: 2 }], {
          dedupToken: "unlisted",
          clickhouseSettings: undefined,
        });
        await transport(TARGET, [{ a: 1 }], {
          dedupToken: "plain",
          clickhouseSettings: undefined,
        });
        await transport(COMPACT_TARGET, [{ a: 1 }], {
          dedupToken: "listed",
          clickhouseSettings: undefined,
        });

        expect(sent.map(kindOf)).toEqual(["lines", "lines", "compact"]);
      });

      test("TELEMETRY_WRITER_NDJSON=false posts the envelope, whatever the target writes", async () => {
        process.env["TELEMETRY_WRITER_NDJSON"] = "false";
        const { send, sent } = makeSend([200]);

        await createTelemetryWriterTransport(undefined, { send })(
          COMPACT_TARGET,
          [{ a: 1 }],
          { dedupToken: "t", clickhouseSettings: undefined },
        );

        expect(sent.map(kindOf)).toEqual(["envelope"]);
      });

      test("the first line names the format, and its count is of the rows alone, not the names line", () => {
        expect(compactHeader({ dedupToken: "t", rowCount: 3 })).toBe(
          '{"tableName":"LogTable","dedupToken":"t","rowCount":3,"format":"JSONCompactEachRowWithNames"}\n',
        );
      });
    });
  });
});
