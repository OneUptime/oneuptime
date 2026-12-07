import crypto from "crypto";
import { promisify } from "util";
import zlib from "zlib";

/*
 * HOW A SOURCE MAP'S JSON IS STORED (#12293).
 *
 * Once for each service, by the SHA-256 of its JSON (hashOf): a chunk whose
 * code did not change between deploys is the same map, and every release
 * that uploads it names the one copy (TelemetrySourceMapContent).
 *
 * Compressed with Brotli: Postgres compresses a long text value on its own
 * (TOAST, pglz), to 20 to 42% of a real map's JSON; Brotli at quality 5
 * takes the same maps to 13 to 29%, at about 40 ms a megabyte, and inflates
 * them in a few. Measured on five maps bundlers wrote (Babel's parser,
 * protobuf.js, axios, source-map, a TypeORM driver):
 *
 *   map                          JSON       pglz   Brotli 5   Brotli 11
 *   @babel/parser index.js.map   1,434,020  31%    20%        17% (2.6 s)
 *   protobuf.min.js.map            444,152  32%    21%        18%
 *   axios.min.js.map               267,025  42%    29%        26%
 *   source-map.min.js.map          257,409  35%    19%        14%
 *   PostgresQueryRunner.js.map     307,853  20%    13%        11%
 *
 * Past 5, each step costs far more time than it saves bytes, as for an
 * investigation's recording, which is kept the same way
 * (InvestigationRecordingCompression). zstd at level 9 lands within a point
 * of quality 5 on every map.
 *
 * Compressed and inflated on the thread pool (zlib's asynchronous calls),
 * never on the event loop.
 */

// Brotli's quality: past 5, each step costs far more time than it saves bytes.
export const SOURCE_MAP_BROTLI_QUALITY: number = 5;

const brotliCompress: (
  buffer: zlib.InputType,
  options: zlib.BrotliOptions,
) => Promise<Buffer> = promisify(zlib.brotliCompress);

const brotliDecompress: (
  buffer: zlib.InputType,
  options: zlib.BrotliOptions,
) => Promise<Buffer> = promisify(zlib.brotliDecompress);

export default class SourceMapStorage {
  // What a map's JSON is named by: the SHA-256 of its UTF-8, in hex.
  public static hashOf(content: string): string {
    return crypto.createHash("sha256").update(content, "utf8").digest("hex");
  }

  // The map's JSON as it is stored: its UTF-8, compressed.
  public static async compress(content: string): Promise<Buffer> {
    const json: Buffer = Buffer.from(content, "utf8");

    return await brotliCompress(json, {
      params: {
        [zlib.constants.BROTLI_PARAM_MODE]: zlib.constants.BROTLI_MODE_TEXT,
        [zlib.constants.BROTLI_PARAM_QUALITY]: SOURCE_MAP_BROTLI_QUALITY,
        [zlib.constants.BROTLI_PARAM_SIZE_HINT]: json.length,
      },
    });
  }

  /*
   * A stored map's JSON. Inflates to no more than the size it was stored
   * with, and throws when it is not Brotli or is not that size.
   */
  public static async inflate(
    compressed: Buffer,
    sizeInBytes: number,
  ): Promise<string> {
    const json: Buffer = await brotliDecompress(compressed, {
      // One byte more than the map's own size, so a longer one is told apart.
      maxOutputLength: Math.max(sizeInBytes, 0) + 1,
    });

    if (json.length !== sizeInBytes) {
      throw new Error(
        `A stored source map inflated to ${json.length} bytes, not the ${sizeInBytes} it was stored with.`,
      );
    }

    return json.toString("utf8");
  }
}
