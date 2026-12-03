import { Readable } from "stream";
import zlib from "zlib";
import {
  INSERT_BODY_GZIP_LEVEL,
  INSERT_BODY_ZSTD_LEVEL,
  InsertBodyCompression,
  compressInsertBody,
  getContentEncoding,
  isZstdAvailable,
  readInsertBodyCompression,
} from "../../../../Server/Utils/AnalyticsDatabase/InsertBodyCompression";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * How a telemetry insert's body is compressed (#12228): zstd level 1 by
 * default, gzip level 1 or nothing when the environment says so, and
 * nothing at all wherever request compression is off, as the compose
 * files have it.
 */

async function readAll(stream: Readable): Promise<Buffer> {
  const chunks: Array<Buffer> = [];
  for await (const chunk of stream) {
    chunks.push(Buffer.from(chunk as Buffer));
  }
  return Buffer.concat(chunks);
}

// JSONEachRow lines, as insertBody streams them: in pieces.
function body(): { pieces: Array<Buffer>; bytes: Buffer } {
  const pieces: Array<Buffer> = [];
  for (let i: number = 0; i < 200; i++) {
    pieces.push(
      Buffer.from(
        `${JSON.stringify({ projectId: "p", spanId: `span-${i}`, name: "GET /api/cart", attributes: { "http.status_code": String(200 + (i % 5)) } })}\n`,
      ),
    );
  }
  return { pieces, bytes: Buffer.concat(pieces) };
}

/*
 * Puts `value` in place of zlib's `name` until the returned function puts the
 * original back. Node's zlib functions are read-only properties, though
 * configurable, so jest.spyOn cannot assign over them.
 */
function replaceInZlib(name: string, value: unknown): () => void {
  const original: PropertyDescriptor | undefined =
    Object.getOwnPropertyDescriptor(zlib, name);

  Object.defineProperty(zlib, name, {
    value: value,
    writable: true,
    enumerable: true,
    configurable: true,
  });

  return (): void => {
    if (original) {
      Object.defineProperty(zlib, name, original);
    } else {
      delete (zlib as unknown as Record<string, unknown>)[name];
    }
  };
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("readInsertBodyCompression", () => {
  test.each([
    [{}, "zstd"],
    [{ CLICKHOUSE_INSERT_COMPRESSION: "zstd" }, "zstd"],
    [{ CLICKHOUSE_INSERT_COMPRESSION: " ZSTD " }, "zstd"],
    [{ CLICKHOUSE_INSERT_COMPRESSION: "gzip" }, "gzip"],
    [{ CLICKHOUSE_INSERT_COMPRESSION: "GZIP" }, "gzip"],
    [{ CLICKHOUSE_INSERT_COMPRESSION: "none" }, "none"],
    [{ CLICKHOUSE_INSERT_COMPRESSION: "" }, "zstd"],
    // Anything else is the default, not an error at boot.
    [{ CLICKHOUSE_INSERT_COMPRESSION: "lz4" }, "zstd"],
    [{ CLICKHOUSE_COMPRESSION_REQUEST: "true" }, "zstd"],
    [{ CLICKHOUSE_COMPRESSION_REQUEST: "" }, "zstd"],
    // Request compression off turns it off for inserts, whatever else is set.
    [{ CLICKHOUSE_COMPRESSION_REQUEST: "false" }, "none"],
    [{ CLICKHOUSE_COMPRESSION_REQUEST: "0" }, "none"],
    [{ CLICKHOUSE_COMPRESSION_REQUEST: "no" }, "none"],
    [{ CLICKHOUSE_COMPRESSION_REQUEST: " FALSE " }, "none"],
    [
      {
        CLICKHOUSE_COMPRESSION_REQUEST: "false",
        CLICKHOUSE_INSERT_COMPRESSION: "zstd",
      },
      "none",
    ],
  ] as Array<[Record<string, string>, InsertBodyCompression]>)(
    "%j reads as %s",
    (env: Record<string, string>, expected: InsertBodyCompression) => {
      expect(readInsertBodyCompression(env)).toBe(expected);
    },
  );

  test("the compose files' environment sends inserts as they are, and Helm's (which sets neither) sends zstd", () => {
    // docker-compose.base.yml and compose.quickstart.yml: ${CLICKHOUSE_COMPRESSION_REQUEST:-false}.
    expect(
      readInsertBodyCompression({ CLICKHOUSE_COMPRESSION_REQUEST: "false" }),
    ).toBe("none");
    // The chart sets neither variable.
    expect(readInsertBodyCompression({})).toBe("zstd");
  });

  test("reads the process environment when given none", () => {
    const saved: string | undefined =
      process.env["CLICKHOUSE_INSERT_COMPRESSION"];
    const savedRequest: string | undefined =
      process.env["CLICKHOUSE_COMPRESSION_REQUEST"];

    try {
      delete process.env["CLICKHOUSE_COMPRESSION_REQUEST"];
      process.env["CLICKHOUSE_INSERT_COMPRESSION"] = "gzip";
      expect(readInsertBodyCompression()).toBe("gzip");
    } finally {
      if (saved === undefined) {
        delete process.env["CLICKHOUSE_INSERT_COMPRESSION"];
      } else {
        process.env["CLICKHOUSE_INSERT_COMPRESSION"] = saved;
      }
      if (savedRequest === undefined) {
        delete process.env["CLICKHOUSE_COMPRESSION_REQUEST"];
      } else {
        process.env["CLICKHOUSE_COMPRESSION_REQUEST"] = savedRequest;
      }
    }
  });

  test("falls back to gzip on a Node without zstd", () => {
    const restore: () => void = replaceInZlib("createZstdCompress", undefined);

    try {
      expect(isZstdAvailable()).toBe(false);
      expect(readInsertBodyCompression({})).toBe("gzip");
      expect(
        readInsertBodyCompression({ CLICKHOUSE_INSERT_COMPRESSION: "zstd" }),
      ).toBe("gzip");
    } finally {
      restore();
    }

    expect(isZstdAvailable()).toBe(true);
  });
});

describe("getContentEncoding", () => {
  test("names the encoding ClickHouse reads the body with, and none for a body as it is", () => {
    expect(getContentEncoding("zstd")).toBe("zstd");
    expect(getContentEncoding("gzip")).toBe("gzip");
    expect(getContentEncoding("none")).toBeNull();
  });
});

describe("compressInsertBody", () => {
  test("zstd: the body, at level 1, as ClickHouse inflates it", async () => {
    const createZstdCompress: typeof zlib.createZstdCompress =
      zlib.createZstdCompress;
    const asked: Array<zlib.ZstdOptions | undefined> = [];
    const restore: () => void = replaceInZlib(
      "createZstdCompress",
      (options?: zlib.ZstdOptions): zlib.ZstdCompress => {
        asked.push(options);
        return createZstdCompress(options);
      },
    );
    const { pieces, bytes } = body();

    let sent: Buffer;
    try {
      sent = await readAll(compressInsertBody(Readable.from(pieces), "zstd"));
    } finally {
      restore();
    }

    expect(zlib.zstdDecompressSync(sent).equals(bytes)).toBe(true);
    expect(sent.byteLength).toBeLessThan(bytes.byteLength / 5);
    // A zstd frame.
    expect(sent.subarray(0, 4)).toEqual(Buffer.from([0x28, 0xb5, 0x2f, 0xfd]));
    expect(asked).toEqual([
      { params: { [zlib.constants.ZSTD_c_compressionLevel]: 1 } },
    ]);
    expect(INSERT_BODY_ZSTD_LEVEL).toBe(1);
  });

  test("gzip: the body, at level 1, as ClickHouse inflates it", async () => {
    const { pieces, bytes } = body();

    const sent: Buffer = await readAll(
      compressInsertBody(Readable.from(pieces), "gzip"),
    );

    expect(zlib.gunzipSync(sent).equals(bytes)).toBe(true);
    // zlib writes "fastest" (4) in the gzip header's XFL byte at level 1; 0 at its default, 6.
    expect(sent[8]).toBe(4);
    expect(zlib.gzipSync(bytes)[8]).toBe(0);
    expect(INSERT_BODY_GZIP_LEVEL).toBe(1);
  });

  test("none: the very stream it was given", () => {
    const stream: Readable = Readable.from(body().pieces);

    expect(compressInsertBody(stream, "none")).toBe(stream);
  });

  test("a body that fails fails the compressed stream with its error", async () => {
    const failing: Readable = new Readable({
      read(): void {
        this.destroy(new Error("the body could not be read"));
      },
    });

    await expect(readAll(compressInsertBody(failing, "zstd"))).rejects.toThrow(
      "the body could not be read",
    );
  });
});
