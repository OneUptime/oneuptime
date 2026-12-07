import zlib from "zlib";
import { promisify } from "util";
import { MAX_DECOMPRESSED_OTLP_BODY_BYTES } from "./OtelPayloadDecompression";

/*
 * A QUEUED BATCH'S BODY, STAGED AS JSON OUT OF ITS JOB (#12279).
 *
 * Fluent, syslog, security events and Kubernetes cost batches rode in their
 * BullMQ job's data: serialized into the job's hash, returned with it every
 * time a worker took it, kept in the completed and failed hashes the queue
 * holds on to, and parsed back by BullMQ before the worker's decode byte
 * budget could see it. They are staged as an OTLP body is instead
 * (TelemetryBodyStore): serialized once, as the job's data was
 * (JSON.stringify, so the worker parses back exactly what it parsed
 * before), zstd-coded in libuv's thread pool rather than on the request
 * thread, and stored under a key the job carries. The worker reads it back
 * under its decode byte budget and deletes it once the job succeeds.
 *
 * JSON larger than the worker inflates (MAX_DECOMPRESSED_OTLP_BODY_BYTES) is
 * stored as it is, and so is all of it on a runtime without zstd.
 */

/*
 * zstd's fastest level: logs' JSON still comes out at a fifth of its size
 * or less, at some 500 MB a second.
 */
export const STAGING_ZSTD_LEVEL: number = 1;

export type StagedJsonEncoding = "zstd" | "none";

export interface StagedJsonBody {
  // What is stored.
  body: Buffer;
  encoding: StagedJsonEncoding;
  // The JSON's size: what the worker holds once the coding is undone.
  jsonBytes: number;
}

// zstd exists in zlib from Node 23.8 / 22.15 (see OtelPayloadDecompression).
const zstdCompressAsync:
  | ((buffer: Buffer, options?: zlib.ZstdOptions) => Promise<Buffer>)
  | null =
  typeof zlib.zstdCompress === "function"
    ? (promisify(zlib.zstdCompress) as unknown as (
        buffer: Buffer,
        options?: zlib.ZstdOptions,
      ) => Promise<Buffer>)
    : null;

/*
 * The bytes zstd-coded at its fastest level, in libuv's thread pool, or null
 * on a runtime without zstd. The queue codes an OTel body that came
 * uncompressed with it too (codeBodyForStore, #12285).
 */
export async function zstdCodeAtFastestLevel(
  bytes: Buffer,
): Promise<Buffer | null> {
  if (!zstdCompressAsync) {
    return null;
  }

  return await zstdCompressAsync(bytes, {
    params: {
      [zlib.constants.ZSTD_c_compressionLevel]: STAGING_ZSTD_LEVEL,
    },
  });
}

export default class TelemetryJsonStaging {
  public static async stage(payload: unknown): Promise<StagedJsonBody> {
    const json: Buffer = Buffer.from(
      TelemetryJsonStaging.serialize(payload),
      "utf8",
    );

    const coded: Buffer | null =
      json.length > MAX_DECOMPRESSED_OTLP_BODY_BYTES
        ? null
        : await zstdCodeAtFastestLevel(json);

    if (!coded) {
      return { body: json, encoding: "none", jsonBytes: json.length };
    }

    return { body: coded, encoding: "zstd", jsonBytes: json.length };
  }

  /*
   * The text a job's data held the body as: JSON.stringify, as BullMQ
   * serializes job data. A body of nothing is "null", which the worker
   * reads as no body, as it read a job without one.
   */
  public static serialize(payload: unknown): string {
    return JSON.stringify(payload) ?? "null";
  }
}
