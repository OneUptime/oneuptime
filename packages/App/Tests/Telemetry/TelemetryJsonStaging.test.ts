import { describe, expect, jest, test, beforeEach } from "@jest/globals";
import TelemetryJsonStaging, {
  StagedJsonBody,
} from "../../FeatureSet/Telemetry/Utils/TelemetryJsonStaging";
import OtelPayloadDecoder, {
  TelemetryBodyMissingError,
} from "../../FeatureSet/Telemetry/Utils/OtelPayloadDecoder";
import { MAX_DECOMPRESSED_OTLP_BODY_BYTES } from "../../FeatureSet/Telemetry/Utils/OtelPayloadDecompression";
import TelemetryBodyStore from "../../FeatureSet/Telemetry/Utils/TelemetryBodyStore";
import {
  DEFAULT_COMPRESSED_DECODE_ESTIMATE_BYTES,
  DEFAULT_UNCOMPRESSED_DECODE_ESTIMATE_BYTES,
  estimateInitialDecodeBytes,
} from "../../FeatureSet/Telemetry/Utils/TelemetryDecodeByteBudget";
import { TelemetryIngestJobData } from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import { JSONObject } from "Common/Types/JSON";

/*
 * A syslog, Fluent, security events or Kubernetes cost batch is staged out
 * of its BullMQ job (#12279): serialized as the job's data serialized it,
 * zstd-coded in libuv's pool and stored as an OTLP body is. What the worker
 * parses back must be exactly what it parsed off the job before.
 */

// The body store, in memory: the contract is what goes in comes back.
const mockBodies: Map<string, Buffer> = new Map<string, Buffer>();

jest.mock("../../FeatureSet/Telemetry/Utils/TelemetryBodyStore", () => {
  let keyCounter: number = 0;

  return {
    __esModule: true,
    default: {
      storeBody: jest.fn(async (buffer: Buffer): Promise<string> => {
        keyCounter++;
        const key: string = `telemetry:body:staging-${keyCounter}`;
        mockBodies.set(key, Buffer.from(buffer));
        return key;
      }),
      readBody: jest.fn(async (key: string): Promise<Buffer | null> => {
        return mockBodies.get(key) ?? null;
      }),
      deleteBody: jest.fn(async (key: string): Promise<void> => {
        mockBodies.delete(key);
      }),
    },
  };
});

const ZSTD_MAGIC: Buffer = Buffer.from([0x28, 0xb5, 0x2f, 0xfd]);

// What a job's data held a batch as, once the worker had parsed it back.
const asTheJobHeldIt: (batch: unknown) => unknown = (
  batch: unknown,
): unknown => {
  return JSON.parse(JSON.stringify({ requestBody: batch }))["requestBody"];
};

const unstage: (staged: StagedJsonBody) => Promise<string> = async (
  staged: StagedJsonBody,
): Promise<string> => {
  return (
    await OtelPayloadDecoder.decompress(staged.body, staged.encoding)
  ).toString("utf-8");
};

// A batch of each kind, as its handler shapes it.
const BATCHES: Array<[string, JSONObject]> = [
  [
    "syslog",
    {
      messages: [
        "<134>1 2026-12-03T10:00:00Z host app 1 ID47 - hello",
        "<13>Dec  3 10:00:00 host app: über ünicode ✓ 日本語 🚀",
      ],
    },
  ],
  [
    "Fluent",
    {
      entries: [
        { log: "line one", stream: "stdout", time: "2026-12-03T10:00:00Z" },
        { message: { nested: [1, 2.5, -0, 1e21, true, null] }, level: "warn" },
      ],
    },
  ],
  [
    "security events",
    {
      events: [{ alert: { signature: "ET SCAN", severity: 2 } }],
      format: "crowdsec",
      connectionId: "6f7b2a8e-1b2c-4d5e-8f90-1234567890ab",
    },
  ],
  [
    "Kubernetes cost",
    {
      clusterName: "prod",
      windowStart: "2026-12-03T09:00:00Z",
      allocations: [
        { namespace: "default", cpuCost: 0.1, ramCost: 0.2, totalCost: 0.3 },
      ],
    },
  ],
];

beforeEach(() => {
  mockBodies.clear();
});

describe("TelemetryJsonStaging.stage", () => {
  test.each(BATCHES)(
    "a %s batch is stored as the JSON its job's data held, zstd-coded",
    async (_kind: string, batch: JSONObject) => {
      const staged: StagedJsonBody = await TelemetryJsonStaging.stage(batch);

      expect(staged.encoding).toBe("zstd");
      expect(staged.body.subarray(0, 4).equals(ZSTD_MAGIC)).toBe(true);

      const json: string = await unstage(staged);

      expect(json).toBe(JSON.stringify(batch));
      expect(staged.jsonBytes).toBe(Buffer.byteLength(json, "utf8"));
      expect(JSON.parse(json)).toStrictEqual(asTheJobHeldIt(batch));
    },
  );

  test("what a worker parses back is what it parsed off the job, whatever the batch holds", async () => {
    const date: Date = new Date("2026-12-03T10:00:00.123Z");
    const withOwnProto: JSONObject = JSON.parse(
      '{"__proto__": {"polluted": true}, "constructor": "x"}',
    ) as JSONObject;

    const batch: Record<string, unknown> = {
      entries: [
        {
          // Dropped, as JSON.stringify drops them from a job's data.
          dropped: undefined,
          fn: (): number => {
            return 1;
          },
          // As their toJSON says.
          at: date,
          bytes: Buffer.from("hi"),
          // A line separator, a lone surrogate, control characters.
          text: 'a\u2028b\u2029c \ud800 \u0000\u001f "quoted" \\ /',
          numbers: [0.1, 1 / 3, Number.MAX_SAFE_INTEGER + 2, -0, NaN, 1e-7],
          own: withOwnProto,
        },
      ],
    };

    const staged: StagedJsonBody = await TelemetryJsonStaging.stage(batch);
    const json: string = await unstage(staged);
    const parsed: unknown = JSON.parse(json);

    expect(parsed).toStrictEqual(asTheJobHeldIt(batch));
    // Key for key, in order: the same text.
    expect(JSON.stringify(parsed)).toBe(JSON.stringify(asTheJobHeldIt(batch)));
    // The key was a key, never a prototype.
    expect(
      Object.prototype.hasOwnProperty.call(
        (parsed as { entries: Array<{ own: Record<string, unknown> }> })
          .entries[0]!.own,
        "__proto__",
      ),
    ).toBe(true);
    expect(({} as { polluted?: boolean }).polluted).toBeUndefined();
  });

  test("its size is the JSON's, in bytes, not in characters", async () => {
    const batch: JSONObject = { messages: ["日本語 🚀"] };
    const staged: StagedJsonBody = await TelemetryJsonStaging.stage(batch);

    expect(staged.jsonBytes).toBe(
      Buffer.byteLength(JSON.stringify(batch), "utf8"),
    );
    expect(staged.jsonBytes).toBeGreaterThan(JSON.stringify(batch).length);
  });

  test("nothing at all is staged as null, as a job without a body was read", async () => {
    expect(TelemetryJsonStaging.serialize(undefined)).toBe("null");

    const staged: StagedJsonBody = await TelemetryJsonStaging.stage(undefined);

    expect(staged.jsonBytes).toBe(4);
    expect(JSON.parse(await unstage(staged))).toBeNull();
  });

  test("a body the size the worker inflates to at most is zstd-coded, and inflates", async () => {
    // JSON.stringify of a string adds its two quotes.
    const batch: string = "x".repeat(MAX_DECOMPRESSED_OTLP_BODY_BYTES - 2);
    const staged: StagedJsonBody = await TelemetryJsonStaging.stage(batch);

    expect(staged.encoding).toBe("zstd");
    expect(staged.jsonBytes).toBe(MAX_DECOMPRESSED_OTLP_BODY_BYTES);
    expect(staged.body.length).toBeLessThan(MAX_DECOMPRESSED_OTLP_BODY_BYTES);

    const inflated: Buffer = await OtelPayloadDecoder.decompress(
      staged.body,
      "zstd",
    );

    expect(inflated.length).toBe(MAX_DECOMPRESSED_OTLP_BODY_BYTES);
    // Compared as a yes or no: a 64 MiB diff helps nobody.
    expect(inflated.equals(Buffer.from(JSON.stringify(batch), "utf8"))).toBe(
      true,
    );
  });

  test("a body past what the worker inflates is stored as it is", async () => {
    const batch: string = "x".repeat(MAX_DECOMPRESSED_OTLP_BODY_BYTES - 1);
    const staged: StagedJsonBody = await TelemetryJsonStaging.stage(batch);

    expect(staged.encoding).toBe("none");
    expect(staged.jsonBytes).toBe(MAX_DECOMPRESSED_OTLP_BODY_BYTES + 1);
    expect(staged.body.length).toBe(MAX_DECOMPRESSED_OTLP_BODY_BYTES + 1);
    expect(staged.body.equals(Buffer.from(JSON.stringify(batch), "utf8"))).toBe(
      true,
    );
  });

  test("it codes the body off the event loop", async () => {
    // Some 24 MiB of log lines that do not all repeat.
    const entries: Array<JSONObject> = [];

    for (let i: number = 0; i < 200_000; i++) {
      entries.push({
        log: `request ${i} took ${(i * 7919) % 1000} ms from 10.0.${i % 256}.${(i * 31) % 256}`,
        stream: i % 2 ? "stdout" : "stderr",
      });
    }

    const order: Array<string> = [];

    setImmediate(() => {
      order.push("event loop turned");
    });

    const staged: StagedJsonBody = await TelemetryJsonStaging.stage({
      entries,
    });

    order.push("staged");

    expect(staged.encoding).toBe("zstd");
    expect(order).toEqual(["event loop turned", "staged"]);
  });
});

describe("OtelPayloadDecoder.decodeJsonFromQueue", () => {
  test.each(BATCHES)(
    "a staged %s batch reads back as the job held it, with its size",
    async (_kind: string, batch: JSONObject) => {
      const staged: StagedJsonBody = await TelemetryJsonStaging.stage(batch);
      const bodyKey: string = await TelemetryBodyStore.storeBody(staged.body);

      const read: { body: unknown; decodedBytes: number } =
        await OtelPayloadDecoder.decodeJsonFromQueue({
          bodyKey: bodyKey,
          encoding: staged.encoding,
        });

      expect(read.body).toStrictEqual(asTheJobHeldIt(batch));
      expect(read.decodedBytes).toBe(staged.jsonBytes);
      // Read, not taken: a retry reads it again.
      expect(mockBodies.has(bodyKey)).toBe(true);
    },
  );

  test("a body stored as it is reads back too", async () => {
    const batch: JSONObject = { messages: ["plain"] };
    const bodyKey: string = await TelemetryBodyStore.storeBody(
      Buffer.from(JSON.stringify(batch), "utf8"),
    );

    await expect(
      OtelPayloadDecoder.decodeJsonFromQueue({
        bodyKey: bodyKey,
        encoding: "none",
      }),
    ).resolves.toEqual({
      body: batch,
      decodedBytes: Buffer.byteLength(JSON.stringify(batch)),
    });
  });

  test("a body that is gone throws TelemetryBodyMissingError", async () => {
    await expect(
      OtelPayloadDecoder.decodeJsonFromQueue({
        bodyKey: "telemetry:body:gone",
        encoding: "zstd",
      }),
    ).rejects.toBeInstanceOf(TelemetryBodyMissingError);
  });

  test("no key at all is a producer's bug, said so", async () => {
    await expect(
      OtelPayloadDecoder.decodeJsonFromQueue({
        bodyKey: "",
        encoding: "zstd",
      }),
    ).rejects.toThrow("bodyKey is required");
  });
});

describe("estimateInitialDecodeBytes for a staged body", () => {
  const MIB: number = 1024 * 1024;

  test("a staged body is held to its JSON's size, whatever else the job says", () => {
    const jobData: Pick<
      TelemetryIngestJobData,
      | "ingestBytes"
      | "ingestionBudgetCharge"
      | "bodyEncoding"
      | "stagedBodyBytes"
    > = {
      stagedBodyBytes: 50 * MIB,
      bodyEncoding: "zstd",
      ingestBytes: 3 * MIB,
    };

    expect(estimateInitialDecodeBytes(jobData)).toBe(50 * MIB);
  });

  test("even past the ceiling an OTLP body is held to", () => {
    expect(
      estimateInitialDecodeBytes({
        stagedBodyBytes: MAX_DECOMPRESSED_OTLP_BODY_BYTES + 1,
        bodyEncoding: "none",
      }),
    ).toBe(MAX_DECOMPRESSED_OTLP_BODY_BYTES + 1);
  });

  test("a size that is no size falls back to what the job's coding says", () => {
    for (const stagedBodyBytes of [0, -1, NaN, Infinity]) {
      expect(
        estimateInitialDecodeBytes({
          stagedBodyBytes: stagedBodyBytes,
          bodyEncoding: "zstd",
        }),
      ).toBe(DEFAULT_COMPRESSED_DECODE_ESTIMATE_BYTES);

      expect(
        estimateInitialDecodeBytes({
          stagedBodyBytes: stagedBodyBytes,
          bodyEncoding: "none",
        }),
      ).toBe(DEFAULT_UNCOMPRESSED_DECODE_ESTIMATE_BYTES);
    }
  });

  test("a fraction of a byte is not held", () => {
    expect(
      estimateInitialDecodeBytes({
        stagedBodyBytes: 1024.9,
        bodyEncoding: "zstd",
      }),
    ).toBe(1024);
  });
});
