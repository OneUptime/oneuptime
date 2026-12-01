import { describe, expect, test, beforeEach } from "@jest/globals";

/*
 * TelemetryBodyStore holds the raw OTLP payload out-of-band in Redis while
 * a BullMQ job references it by key. The critical invariant (the fix for the
 * deploy-time "Invalid resourceSpans format" bursts): a READ must NOT delete
 * the body — otherwise a job that fails a transient downstream error after
 * reading (e.g. ClickHouse not yet connected) loses its body, and every retry
 * decodes an empty payload and fails permanently. The body is reclaimed only
 * via deleteBody(), which the worker calls after the job succeeds.
 *
 * These tests back the store with an in-memory fake Redis client.
 */

const backingStore: Map<string, Buffer> = new Map();
let connected: boolean = true;
let lastSetArgs: Array<unknown> = [];

let expireCalls: Array<[string, number]> = [];

const fakeClient: {
  set: (key: string, value: Buffer, ...rest: Array<unknown>) => Promise<string>;
  getBuffer: (key: string) => Promise<Buffer | null>;
  del: (key: string) => Promise<number>;
  expire: (key: string, seconds: number) => Promise<number>;
} = {
  expire: (key: string, seconds: number): Promise<number> => {
    expireCalls.push([key, seconds]);
    return Promise.resolve(backingStore.has(key) ? 1 : 0);
  },
  set: (
    key: string,
    value: Buffer,
    ...rest: Array<unknown>
  ): Promise<string> => {
    backingStore.set(key, value);
    lastSetArgs = [key, value, ...rest];
    return Promise.resolve("OK");
  },
  getBuffer: (key: string): Promise<Buffer | null> => {
    return Promise.resolve(
      backingStore.has(key) ? backingStore.get(key)! : null,
    );
  },
  del: (key: string): Promise<number> => {
    const existed: boolean = backingStore.delete(key);
    return Promise.resolve(existed ? 1 : 0);
  },
};

jest.mock("Common/Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: (): unknown => {
        return connected ? fakeClient : null;
      },
      isConnected: (): boolean => {
        return connected;
      },
    },
  };
});

// eslint-disable-next-line @typescript-eslint/no-var-requires
import TelemetryBodyStore, {
  DEFAULT_BODY_TTL_SECONDS,
  readBodyTtlSecondsFromEnv,
} from "../../FeatureSet/Telemetry/Utils/TelemetryBodyStore";

describe("TelemetryBodyStore lifecycle", () => {
  beforeEach(() => {
    backingStore.clear();
    connected = true;
    lastSetArgs = [];
    expireCalls = [];
  });

  test("storeBody returns a namespaced key and writes with a 6-hour TTL", async () => {
    const buffer: Buffer = Buffer.from("otlp");
    const key: string = await TelemetryBodyStore.storeBody(buffer);

    expect(key.startsWith("telemetry:body:")).toBe(true);
    /*
     * Binary SET with an atomic 6h ("EX", 21600) expiry: longer than a job
     * is ever held while ClickHouse refuses its rows (an hour, three tries),
     * so its body is there when it is tried again (2026-11-27). The TTL only
     * reclaims orphans: a stored or failed job deletes its body.
     */
    expect(lastSetArgs).toEqual([key, buffer, "EX", 6 * 60 * 60]);
  });

  test("the TTL is six hours unless TELEMETRY_BODY_TTL_SECONDS says otherwise", () => {
    const saved: string | undefined = process.env["TELEMETRY_BODY_TTL_SECONDS"];

    try {
      delete process.env["TELEMETRY_BODY_TTL_SECONDS"];
      expect(DEFAULT_BODY_TTL_SECONDS).toBe(6 * 60 * 60);
      expect(readBodyTtlSecondsFromEnv()).toBe(DEFAULT_BODY_TTL_SECONDS);

      process.env["TELEMETRY_BODY_TTL_SECONDS"] = "86400";
      expect(readBodyTtlSecondsFromEnv()).toBe(86400);

      process.env["TELEMETRY_BODY_TTL_SECONDS"] = "0";
      expect(readBodyTtlSecondsFromEnv()).toBe(DEFAULT_BODY_TTL_SECONDS);

      process.env["TELEMETRY_BODY_TTL_SECONDS"] = "a while";
      expect(readBodyTtlSecondsFromEnv()).toBe(DEFAULT_BODY_TTL_SECONDS);
    } finally {
      if (saved === undefined) {
        delete process.env["TELEMETRY_BODY_TTL_SECONDS"];
      } else {
        process.env["TELEMETRY_BODY_TTL_SECONDS"] = saved;
      }
    }
  });

  test("refreshTtl gives a body its full TTL again, for a job held a long time", async () => {
    const key: string = await TelemetryBodyStore.storeBody(Buffer.from("otlp"));

    TelemetryBodyStore.refreshTtl(key);
    await Promise.resolve();

    expect(expireCalls).toEqual([[key, 6 * 60 * 60]]);
  });

  test("refreshTtl does nothing without Redis, and never throws", () => {
    connected = false;

    expect(() => {
      TelemetryBodyStore.refreshTtl("telemetry:body:x");
    }).not.toThrow();
    expect(expireCalls).toEqual([]);
  });

  test("storeBody throws when Redis is disconnected (so HTTP enqueue 5xxs)", async () => {
    connected = false;
    await expect(
      TelemetryBodyStore.storeBody(Buffer.from("x")),
    ).rejects.toThrow(/Redis not connected/);
  });

  test("readBody returns the stored body WITHOUT deleting it (retry-safe)", async () => {
    const key: string = await TelemetryBodyStore.storeBody(Buffer.from("otlp"));

    const first: Buffer | null = await TelemetryBodyStore.readBody(key);
    const second: Buffer | null = await TelemetryBodyStore.readBody(key);

    // Both reads succeed — a transient-failure retry can re-read the body.
    expect(first?.toString()).toBe("otlp");
    expect(second?.toString()).toBe("otlp");
    expect(backingStore.has(key)).toBe(true);
  });

  test("deleteBody reclaims the body after the job succeeds", async () => {
    const key: string = await TelemetryBodyStore.storeBody(Buffer.from("otlp"));
    expect(backingStore.has(key)).toBe(true);

    await TelemetryBodyStore.deleteBody(key);

    expect(backingStore.has(key)).toBe(false);
    expect(await TelemetryBodyStore.readBody(key)).toBeNull();
  });

  test("readBody returns null for a lost/expired body", async () => {
    expect(
      await TelemetryBodyStore.readBody("telemetry:body:does-not-exist"),
    ).toBeNull();
  });

  test("readBody throws when Redis is disconnected (so the job retries)", async () => {
    connected = false;
    await expect(
      TelemetryBodyStore.readBody("telemetry:body:x"),
    ).rejects.toThrow(/Redis not connected/);
  });

  test("deleteBody is a no-op when Redis is disconnected (TTL backstops)", async () => {
    connected = false;
    await expect(
      TelemetryBodyStore.deleteBody("telemetry:body:x"),
    ).resolves.toBeUndefined();
  });
});
