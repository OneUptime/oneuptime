import SourceMapStorage, {
  SOURCE_MAP_BROTLI_QUALITY,
} from "../../../../Server/Utils/Telemetry/SourceMapStorage";
import SourceMapResolver from "../../../../Server/Utils/Telemetry/SourceMapResolver";
import { bundleSourceMap } from "./Fixtures/BundleSourceMap";
import crypto from "crypto";
import zlib from "zlib";
import { describe, expect, test } from "@jest/globals";

/*
 * How a source map's JSON is stored (#12293): named by its SHA-256, kept
 * as Brotli, read back only as the bytes it was stored as.
 */

const SMALL_MAP: string = JSON.stringify({
  version: 3,
  file: "main.abc123.js",
  names: ["greet", "name", "onSelect"],
  sources: ["webpack://my-app/./src/greet.ts"],
  sourcesContent: [
    "export function greet(user) {\n  const name = user.name;\n  return `Hello, ${name}!`;\n}",
  ],
  mappings: "AAAgBA,oBACRC,yBAIQC,eACPF",
});

describe("a source map's name", () => {
  test("is the SHA-256 of its JSON's UTF-8, in hex", () => {
    expect(SourceMapStorage.hashOf("abc")).toBe(
      "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    );

    const withAccents: string =
      '{"sourcesContent":["const café = \\"Grüße ✓\\";"]}';

    expect(SourceMapStorage.hashOf(withAccents)).toBe(
      crypto
        .createHash("sha256")
        .update(Buffer.from(withAccents, "utf8"))
        .digest("hex"),
    );
  });

  test("tells apart JSON that differs by a byte, and not the same JSON uploaded twice", () => {
    expect(SourceMapStorage.hashOf(SMALL_MAP)).toBe(
      SourceMapStorage.hashOf(String(SMALL_MAP)),
    );
    expect(SourceMapStorage.hashOf(SMALL_MAP)).not.toBe(
      SourceMapStorage.hashOf(`${SMALL_MAP} `),
    );
  });
});

describe("a source map, stored", () => {
  test("inflates to the JSON it was given, characters outside ASCII included", async () => {
    const json: string = SMALL_MAP.replace("Hello", "Grüße, ✓ 你好");
    const sizeInBytes: number = Buffer.byteLength(json, "utf8");

    const stored: Buffer = await SourceMapStorage.compress(json);

    await expect(SourceMapStorage.inflate(stored, sizeInBytes)).resolves.toBe(
      json,
    );
  });

  test("is Brotli at quality 5, which any Brotli reader inflates", async () => {
    const stored: Buffer = await SourceMapStorage.compress(SMALL_MAP);

    expect(SOURCE_MAP_BROTLI_QUALITY).toBe(5);
    expect(zlib.brotliDecompressSync(stored).toString("utf8")).toBe(SMALL_MAP);
  });

  test("a bundle's map takes at most a quarter of its bytes, and resolves as the JSON did", async () => {
    const json: string = bundleSourceMap();
    const sizeInBytes: number = Buffer.byteLength(json, "utf8");

    expect(sizeInBytes).toBeGreaterThan(400 * 1024);

    const stored: Buffer = await SourceMapStorage.compress(json);

    // Measured: 23% of the 494 KB, where Postgres's own compression of it as text kept 34%.
    expect(stored.length).toBeLessThanOrEqual(sizeInBytes * 0.25);

    const inflated: string = await SourceMapStorage.inflate(
      stored,
      sizeInBytes,
    );

    expect(inflated).toBe(json);
    expect(() => {
      SourceMapResolver.validateSourceMapContent(inflated);
    }).not.toThrow();
  });

  test("one that is not the size it was stored with is refused, not read", async () => {
    const sizeInBytes: number = Buffer.byteLength(SMALL_MAP, "utf8");
    const stored: Buffer = await SourceMapStorage.compress(SMALL_MAP);

    await expect(
      SourceMapStorage.inflate(stored, sizeInBytes - 1),
    ).rejects.toThrow();
    await expect(
      SourceMapStorage.inflate(stored, sizeInBytes + 1),
    ).rejects.toThrow(
      `A stored source map inflated to ${sizeInBytes} bytes, not the ${
        sizeInBytes + 1
      } it was stored with.`,
    );
  });

  test("one that is not Brotli is refused", async () => {
    await expect(
      SourceMapStorage.inflate(Buffer.from("not brotli at all"), 17),
    ).rejects.toThrow();
  });

  test("one that inflates far past its size stops at its size and a byte", async () => {
    // 16 MB of one byte: a few KB of Brotli.
    const bomb: Buffer = zlib.brotliCompressSync(
      Buffer.alloc(16 * 1024 * 1024),
      { params: { [zlib.constants.BROTLI_PARAM_QUALITY]: 1 } },
    );

    expect(bomb.length).toBeLessThan(4096);

    await expect(SourceMapStorage.inflate(bomb, 1000)).rejects.toThrow();
  });
});
