import { ExpressRequest } from "Common/Server/Utils/Express";
import OtelPayloadDecoder from "../OtelPayloadDecoder";
import { MAX_OTLP_REQUEST_BYTES } from "../../Middleware/OtelRequestMiddleware";
import IngestRequestMetrics from "../../Middleware/IngestRequestMetrics";
import {
  CloudStreamBodyTooLarge,
  drainCloudStreamBody,
  readCloudStreamBody,
} from "../CloudStreamBody";
import CompatibleBodyDecoding, {
  CompatibleBodyEncoding,
  CompatibleBodyError,
  CompatibleBodyLimits,
} from "./CompatibleBodyDecoding";

/*
 * A COMPATIBLE ENDPOINT'S BODY: READ RAW, BOUNDED, AND DECODED.
 *
 * StartServer leaves the compatible endpoints' paths to them
 * (isCompatibleIngestPath), because what they are sent is nothing a body
 * parser reads: snappy-compressed protobuf from Prometheus and Loki,
 * Splunk's concatenated JSON objects, Sentry's newline-delimited envelopes.
 * Each reads its body here, AFTER its ingestion key has been checked, so a
 * request without a key is answered before a byte of its body is held.
 *
 * The body may be at most MAX_OTLP_REQUEST_BYTES as sent (the OTLP routes'
 * ceiling; the shipped nginx cuts /telemetry to 4 MiB) and at most
 * MAX_DECOMPRESSED_OTLP_BODY_BYTES once its coding is undone, unless the
 * endpoint holds it to less (CompatibleBodyLimits). The codings are the
 * ones these tools send: gzip, deflate (zlib or raw), zstd, brotli
 * (Sentry's Python SDK) and snappy (Prometheus remote write).
 *
 * The coding is undone where the body is translated (CompatibleBodyDecoding,
 * in a translation thread): readUndecoded reads it, and says what it is.
 */

export {
  CompatibleBodyError,
  type CompatibleBodyEncoding,
  type CompatibleBodyLimits,
} from "./CompatibleBodyDecoding";

export const SUPPORTED_COMPATIBLE_CONTENT_ENCODINGS: ReadonlyArray<string> = [
  "gzip",
  "deflate",
  "zstd",
  "br",
  "snappy",
];

// A body as sent, and the coding to undo.
export interface CompatibleUndecodedBody {
  raw: Buffer;
  encoding: CompatibleBodyEncoding;
}

export default class CompatibleIngestBody {
  /*
   * The request's Content-Encoding in this module's vocabulary, or null for
   * a coding none of these endpoints can undo (or two codings stacked).
   */
  public static encodingOf(
    contentEncoding: string | Array<string> | undefined,
  ): CompatibleBodyEncoding | null {
    const headerValue: string = Array.isArray(contentEncoding)
      ? contentEncoding.join(",")
      : contentEncoding ?? "";

    const codings: Array<string> = headerValue
      .split(",")
      .map((coding: string): string => {
        return coding.trim().toLowerCase();
      })
      .filter((coding: string): boolean => {
        return coding.length > 0 && coding !== "identity";
      });

    if (codings.length === 1 && codings[0] === "snappy") {
      return "snappy";
    }

    if (codings.length === 1 && codings[0] === "br") {
      return "br";
    }

    return OtelPayloadDecoder.encodingFromContentEncoding(headerValue);
  }

  /*
   * The body as sent, at most MAX_OTLP_REQUEST_BYTES. A body a parser read
   * first (a JSON one some middleware reached before this route) is given
   * back as the bytes it was, so a route still works behind a stack that
   * did not leave its path alone. Its size is recorded in OneUptime's own
   * ingest metrics (IngestRequestMetrics) once it is read.
   */
  public static async readRaw(
    req: ExpressRequest,
    limits?: CompatibleBodyLimits | undefined,
  ): Promise<Buffer> {
    const raw: Buffer = await CompatibleIngestBody.readSent(req, limits);

    IngestRequestMetrics.recordPayloadSize(req, raw.length);

    return raw;
  }

  private static async readSent(
    req: ExpressRequest,
    limits?: CompatibleBodyLimits | undefined,
  ): Promise<Buffer> {
    const body: unknown = req.body;
    const maxBodyBytes: number = CompatibleIngestBody.maxBodyBytes(limits);

    if (Buffer.isBuffer(body)) {
      if (body.length > maxBodyBytes) {
        throw CompatibleIngestBody.tooLarge(maxBodyBytes);
      }

      return body;
    }

    if (body instanceof Uint8Array) {
      return Buffer.from(body);
    }

    if (typeof body === "string") {
      return Buffer.from(body, "utf8");
    }

    if (
      body &&
      typeof body === "object" &&
      Object.keys(body as Record<string, unknown>).length > 0
    ) {
      return Buffer.from(JSON.stringify(body), "utf8");
    }

    try {
      return await readCloudStreamBody(req, maxBodyBytes);
    } catch (error) {
      if (error instanceof CloudStreamBodyTooLarge) {
        throw CompatibleIngestBody.tooLarge(maxBodyBytes);
      }

      throw error;
    }
  }

  /*
   * The body as sent, and the coding read() would undo: a coding none of
   * these endpoints can undo is a 415 before the body is read.
   * `assumeEncoding` is what a protocol sends without saying so.
   */
  public static async readUndecoded(
    req: ExpressRequest,
    options?: {
      assumeEncoding?: CompatibleBodyEncoding | undefined;
      limits?: CompatibleBodyLimits | undefined;
    },
  ): Promise<CompatibleUndecodedBody> {
    const encoding: CompatibleBodyEncoding | null =
      CompatibleIngestBody.encodingOf(req.headers["content-encoding"]);

    if (encoding === null) {
      drainCloudStreamBody(req);
      throw new CompatibleBodyError(
        415,
        `Unsupported Content-Encoding "${String(
          req.headers["content-encoding"],
        ).slice(
          0,
          100,
        )}". Send the body uncompressed or compressed with one of: ${SUPPORTED_COMPATIBLE_CONTENT_ENCODINGS.join(", ")}.`,
      );
    }

    const raw: Buffer = await CompatibleIngestBody.readRaw(
      req,
      options?.limits,
    );

    return {
      raw: raw,
      encoding:
        encoding === "none" && options?.assumeEncoding
          ? options.assumeEncoding
          : encoding,
    };
  }

  /*
   * The body with its Content-Encoding undone. `assumeEncoding` is what a
   * protocol sends without saying so: Prometheus remote write is always
   * snappy, whether or not a sender sets the header.
   */
  public static async read(
    req: ExpressRequest,
    options?: {
      assumeEncoding?: CompatibleBodyEncoding | undefined;
      limits?: CompatibleBodyLimits | undefined;
    },
  ): Promise<Buffer> {
    const body: CompatibleUndecodedBody =
      await CompatibleIngestBody.readUndecoded(req, options);

    return await CompatibleBodyDecoding.decode(
      body.raw,
      body.encoding,
      options?.limits,
    );
  }

  public static async decode(
    raw: Buffer,
    encoding: CompatibleBodyEncoding,
    limits?: CompatibleBodyLimits | undefined,
  ): Promise<Buffer> {
    return await CompatibleBodyDecoding.decode(raw, encoding, limits);
  }

  // The most a body may be as sent: the endpoint's ceiling, or the shared one.
  public static maxBodyBytes(
    limits?: CompatibleBodyLimits | undefined,
  ): number {
    return Math.min(
      MAX_OTLP_REQUEST_BYTES,
      limits?.maxBodyBytes ?? MAX_OTLP_REQUEST_BYTES,
    );
  }

  // The most a body may be once its coding is undone.
  public static maxDecompressedBytes(
    limits?: CompatibleBodyLimits | undefined,
  ): number {
    return CompatibleBodyDecoding.maxDecompressedBytes(limits);
  }

  public static decompressesTooLarge(
    maxDecompressedBytes: number,
  ): CompatibleBodyError {
    return CompatibleBodyDecoding.decompressesTooLarge(maxDecompressedBytes);
  }

  private static tooLarge(maxBodyBytes: number): CompatibleBodyError {
    return new CompatibleBodyError(
      413,
      `The request body may not exceed ${maxBodyBytes} bytes.`,
    );
  }
}
