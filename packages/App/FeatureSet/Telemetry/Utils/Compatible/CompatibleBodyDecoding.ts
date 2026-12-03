import zlib from "zlib";
import { promisify } from "util";
import {
  MAX_DECOMPRESSED_OTLP_BODY_BYTES,
  OtelPayloadEncoding,
  decompressOtelPayload,
} from "../OtelPayloadDecompression";
import SnappyBlock, { SnappyTooLargeError } from "./SnappyBlock";

/*
 * UNDOING A COMPATIBLE ENDPOINT'S CONTENT CODING.
 *
 * CompatibleIngestBody reads a compatible endpoint's body on the request
 * thread; this undoes its coding, where the body is translated: in a
 * translation thread (CompatibleTranslation), or on the request thread
 * when there is none. It imports only zlib and SnappyBlock, so a thread
 * loads it without Express or the metrics the reading side needs.
 *
 * The codings are the ones these tools send: gzip, deflate (zlib or raw),
 * zstd, brotli (Sentry's Python SDK) and snappy (Prometheus remote write).
 * A body may be at most MAX_DECOMPRESSED_OTLP_BODY_BYTES once its coding
 * is undone, unless the endpoint holds it to less (CompatibleBodyLimits).
 */

export type CompatibleBodyEncoding = OtelPayloadEncoding | "snappy" | "br";

// An endpoint's own ceilings, below the shared ones.
export interface CompatibleBodyLimits {
  // As sent.
  maxBodyBytes?: number | undefined;
  // Once its coding is undone.
  maxDecompressedBytes?: number | undefined;
}

export class CompatibleBodyError extends Error {
  public readonly statusCode: number;

  public constructor(statusCode: number, message: string) {
    super(message);
    this.name = "CompatibleBodyError";
    this.statusCode = statusCode;
  }
}

const brotliDecompressAsync: (
  buffer: Buffer | Uint8Array,
  options?: zlib.BrotliOptions,
) => Promise<Buffer> = promisify(zlib.brotliDecompress) as unknown as (
  buffer: Buffer | Uint8Array,
  options?: zlib.BrotliOptions,
) => Promise<Buffer>;

export default class CompatibleBodyDecoding {
  /*
   * The body with its coding undone: a 413 past the endpoint's decompressed
   * ceiling, a 400 for bytes that are not what their coding says.
   */
  public static async decode(
    raw: Buffer,
    encoding: CompatibleBodyEncoding,
    limits?: CompatibleBodyLimits | undefined,
  ): Promise<Buffer> {
    const maxDecompressedBytes: number =
      CompatibleBodyDecoding.maxDecompressedBytes(limits);

    try {
      if (encoding === "snappy") {
        return SnappyBlock.decompress(raw, maxDecompressedBytes);
      }

      if (encoding === "br") {
        return await brotliDecompressAsync(raw, {
          maxOutputLength: maxDecompressedBytes,
        });
      }

      const decoded: Buffer = await decompressOtelPayload(raw, encoding);

      /*
       * The shared decoder stops at the shared ceiling; a lower one of the
       * endpoint's own is held here. A body sent as it is counts as its
       * own decompressed size.
       */
      if (decoded.length > maxDecompressedBytes) {
        throw CompatibleBodyDecoding.decompressesTooLarge(maxDecompressedBytes);
      }

      return decoded;
    } catch (error) {
      if (error instanceof CompatibleBodyError) {
        throw error;
      }

      if (
        error instanceof SnappyTooLargeError ||
        (error as { code?: string } | null)?.code === "ERR_BUFFER_TOO_LARGE"
      ) {
        throw CompatibleBodyDecoding.decompressesTooLarge(maxDecompressedBytes);
      }

      throw new CompatibleBodyError(
        400,
        `The request body is not valid ${encoding} data.`,
      );
    }
  }

  // The most a body may be once its coding is undone.
  public static maxDecompressedBytes(
    limits?: CompatibleBodyLimits | undefined,
  ): number {
    return Math.min(
      MAX_DECOMPRESSED_OTLP_BODY_BYTES,
      limits?.maxDecompressedBytes ?? MAX_DECOMPRESSED_OTLP_BODY_BYTES,
    );
  }

  public static decompressesTooLarge(
    maxDecompressedBytes: number,
  ): CompatibleBodyError {
    return new CompatibleBodyError(
      413,
      `The request body may not decompress to more than ${maxDecompressedBytes} bytes.`,
    );
  }
}
