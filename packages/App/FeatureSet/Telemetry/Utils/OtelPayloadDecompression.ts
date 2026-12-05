import zlib from "zlib";
import { promisify } from "util";

/*
 * UNDOING A TELEMETRY BODY'S CONTENT CODING.
 *
 * What OtelPayloadDecoder undoes before it decodes a queued OTLP body, and
 * what the compatible endpoints undo before they translate a request
 * (CompatibleBodyDecoding). It imports nothing but zlib, so the compatible
 * endpoints' translation threads (CompatibleTranslationWorker.cjs) load it
 * without the Redis client, the queue or the logger OtelPayloadDecoder
 * brings with it.
 */

/*
 * `zlib.gunzip` accepts a Node Buffer directly (Buffer IS a Uint8Array
 * subclass at runtime), so the raw payload Buffer read from Redis is passed
 * straight through — wrapping it in `new Uint8Array(raw)` first would
 * allocate and memcpy the entire payload (tens of MB for large batches)
 * per job for no behavioural difference. The `as unknown as` cast is
 * forced by TypeScript 5.7+ generic typed arrays: our pinned @types/node
 * declares `Buffer.slice()` in a way that no longer structurally matches
 * the lib `Uint8Array`, so `Buffer` fails to assign to `zlib.InputType`
 * at the type level even though it is valid at runtime (same workaround
 * as the promisified gunzip in SessionReplayIngestService).
 */
export const gunzipAsync: (
  buffer: Buffer | Uint8Array,
  options?: zlib.ZlibOptions,
) => Promise<Buffer> = promisify(zlib.gunzip) as unknown as (
  buffer: Buffer | Uint8Array,
  options?: zlib.ZlibOptions,
) => Promise<Buffer>;

// Same Buffer pass-through and cast as gunzipAsync above.
const inflateAsync: (
  buffer: Buffer | Uint8Array,
  options?: zlib.ZlibOptions,
) => Promise<Buffer> = promisify(zlib.inflate) as unknown as (
  buffer: Buffer | Uint8Array,
  options?: zlib.ZlibOptions,
) => Promise<Buffer>;

const inflateRawAsync: (
  buffer: Buffer | Uint8Array,
  options?: zlib.ZlibOptions,
) => Promise<Buffer> = promisify(zlib.inflateRaw) as unknown as (
  buffer: Buffer | Uint8Array,
  options?: zlib.ZlibOptions,
) => Promise<Buffer>;

/*
 * zstd only exists in zlib from Node 23.8 / 22.15. The App image runs Node
 * 26, but promisify(undefined) throws at import, which would take the whole
 * telemetry worker down on an older runtime - so probe for it, and let
 * encodingFromContentEncoding refuse zstd at admission when it is missing
 * rather than accept bodies this process could never decode.
 */
const zstdDecompressAsync:
  | ((
      buffer: Buffer | Uint8Array,
      options?: zlib.ZstdOptions,
    ) => Promise<Buffer>)
  | null =
  typeof zlib.zstdDecompress === "function"
    ? (promisify(zlib.zstdDecompress) as unknown as (
        buffer: Buffer | Uint8Array,
        options?: zlib.ZstdOptions,
      ) => Promise<Buffer>)
    : null;

// Whether this Node runtime can undo zstd (see zstdDecompressAsync).
export const IS_ZSTD_DECOMPRESSION_AVAILABLE: boolean =
  zstdDecompressAsync !== null;

/*
 * Decompressed-payload ceiling for ONE queued OTLP body.
 *
 * The inflate runs in the BullMQ worker, where TELEMETRY_CONCURRENCY (100
 * by default) jobs can be in flight on one pod, so an unbounded inflate is
 * unbounded a hundred times over. Only OTLP/HTTP bodies are ever compressed
 * here: nginx caps them, as sent, at 4 MiB on /otlp and /telemetry (and
 * OtelRequestMiddleware at MAX_OTLP_REQUEST_BYTES without nginx in front),
 * and gzip on OTLP protobuf runs about 5-15x, so a legitimate batch fits
 * under this. A hostile one reaches four figures of amplification and would
 * otherwise take the pod out. An OTLP/gRPC export reaches this inflate
 * only as the queue coded it: grpc-js decompresses any transport-level
 * grpc-encoding frame itself, bounded by the server's 50 MB
 * `grpc.max_receive_message_length`, and TelemetryQueueService zstd-codes
 * the protobuf bytes it hands over before it stores them (codeBodyForStore,
 * #12285) - never a body past this ceiling, which it stores as it came.
 *
 * The same ceiling bounds the OUTPUT of every content coding the decoder
 * accepts (gzip, deflate, zstd). `maxOutputLength` is honoured because these
 * are zlib's CONVENIENCE apis - `gunzip`, `inflate`, `inflateRaw` and
 * `zstdDecompress` all reject with ERR_BUFFER_TOO_LARGE past it (asserted per
 * coding in OtlpContentEncoding.test.ts). On a `createGunzip`-style stream it
 * is accepted and silently ignored. It does not bound the decoder's own
 * history window: deflate's is fixed at 32 KiB, but zstd's is whatever the
 * frame declares, so that one is capped separately by
 * MAX_ZSTD_WINDOW_LOG below.
 */
export const MAX_DECOMPRESSED_OTLP_BODY_BYTES: number = 64 * 1024 * 1024;

/*
 * Largest zstd window (2^24 = 16 MiB) the worker will allocate for one body.
 * A zstd frame names its own window size, and libzstd's default limit is
 * 2^27 = 128 MiB. The decoder fills that window alongside the output, so a
 * ~2 KB frame declaring a 128 MiB window roughly doubled what a job could
 * hold before maxOutputLength tripped, times TELEMETRY_CONCURRENCY. (With
 * ten such frames in flight, peak RSS measured 1.3 GiB, against 0.7 GiB for
 * ten gzip bombs.) Past this limit the decode fails straight away with
 * ZSTD_error_frameParameter_windowTooLarge.
 *
 * Nothing legitimate needs more. RFC 9659 says encoders MUST NOT use a
 * window over 8 MB for the "zstd" HTTP content coding. The Collector's
 * encoder (klauspost/compress, GH#3978's exporter) tops out at 8 MiB. So does
 * libzstd at levels 1-19, whether its window is declared or implied by a
 * single-segment frame's content size. That leaves 2x headroom for
 * non-conforming senders. Only an encoder deliberately configured past it
 * (zstd's --ultra levels, or --long) is refused - in the worker, after the
 * 200, like a gzip batch over the output ceiling.
 */
export const MAX_ZSTD_WINDOW_LOG: number = 24;

/*
 * How a queued OTLP body is compressed - the decode vocabulary shared by
 * the HTTP enqueue (TelemetryQueueService) and the worker (decodeFromQueue).
 * "deflate" covers both the zlib-wrapped (RFC 1950) and the raw (RFC 1951)
 * framing; decompressOtelPayload() tells them apart from the first two
 * bytes.
 */
export type OtelPayloadEncoding = "gzip" | "deflate" | "zstd" | "none";

/*
 * RFC 1950 zlib header check: CM (low nibble of CMF) is 8 = deflate, CINFO
 * (high nibble) is a window of at most 32 KiB, and CMF*256 + FLG is a
 * multiple of 31. A raw deflate stream from a conforming encoder never
 * passes it: a low nibble of 8 there means a non-final STORED block whose
 * padding bit 3 is set, and encoders write that padding as zeros.
 */
function isZlibWrapped(raw: Buffer): boolean {
  if (raw.length < 2) {
    return false;
  }

  const cmf: number = raw[0]!;
  const flg: number = raw[1]!;

  return (cmf & 0x0f) === 8 && cmf >> 4 <= 7 && (cmf * 256 + flg) % 31 === 0;
}

/*
 * A body that inflated past the size it declared (#12284). The worker
 * reserves a coded body's decode bytes from the size its own header gives
 * (gzip's ISIZE, a zstd frame's content size) and inflates it no further
 * than that. A body this is thrown for is not what it said: a gzip body of
 * several members declares only its last, a zstd body of several frames
 * only its first, and a hostile one whatever it likes. The worker reads it
 * again under the ceiling a body with no size of its own reserves
 * (ProcessTelemetry), so it decodes, or fails, exactly as it did before.
 */
export class TelemetryBodyLargerThanDeclaredError extends Error {
  public readonly declaredBytes: number;

  public constructor(declaredBytes: number) {
    super(
      `The queued telemetry body inflates past the ${declaredBytes} bytes it declared.`,
    );
    this.name = "TelemetryBodyLargerThanDeclaredError";
    this.declaredBytes = declaredBytes;
  }
}

/*
 * Undo the body's content coding. Output is capped at
 * MAX_DECOMPRESSED_OTLP_BODY_BYTES whatever the coding, and zstd's window
 * at MAX_ZSTD_WINDOW_LOG. An encoding this build does not know throws
 * instead of falling through to "none": parsing compressed bytes as
 * protobuf or JSON can only fail later with a less useful error, and
 * silently treating an unknown coding as identity is how GH#3978's zstd
 * batches were lost.
 *
 * With `maxDecodedBytes` under the ceiling - the size the body declared -
 * the output is capped there instead, and a body that would pass it throws
 * TelemetryBodyLargerThanDeclaredError rather than inflating on (#12284).
 */
export async function decompressOtelPayload(
  raw: Buffer,
  encoding: OtelPayloadEncoding,
  maxDecodedBytes?: number | undefined,
): Promise<Buffer> {
  /*
   * zlib takes no cap under 1 byte, and an empty body declares 0: its
   * inflate gives nothing, so 1 lets it through and stops anything more.
   */
  const declaredLimit: number | undefined =
    typeof maxDecodedBytes === "number" &&
    Number.isFinite(maxDecodedBytes) &&
    maxDecodedBytes < MAX_DECOMPRESSED_OTLP_BODY_BYTES
      ? Math.max(1, Math.floor(maxDecodedBytes))
      : undefined;
  const maxOutputLength: number =
    declaredLimit ?? MAX_DECOMPRESSED_OTLP_BODY_BYTES;

  try {
    switch (encoding) {
      case "none":
        return raw;
      case "gzip":
        return await gunzipAsync(raw, {
          maxOutputLength: maxOutputLength,
        });
      case "deflate":
        return isZlibWrapped(raw)
          ? await inflateAsync(raw, {
              maxOutputLength: maxOutputLength,
            })
          : await inflateRawAsync(raw, {
              maxOutputLength: maxOutputLength,
            });
      case "zstd":
        if (!zstdDecompressAsync) {
          throw new Error(
            "OtelPayloadDecoder: zstd body, but this Node runtime has no zlib.zstdDecompress",
          );
        }
        return await zstdDecompressAsync(raw, {
          maxOutputLength: maxOutputLength,
          params: {
            [zlib.constants.ZSTD_d_windowLogMax]: MAX_ZSTD_WINDOW_LOG,
          },
        });
      default:
        throw new Error(
          `OtelPayloadDecoder: unknown body encoding "${String(encoding)}"`,
        );
    }
  } catch (error) {
    if (
      declaredLimit !== undefined &&
      (error as { code?: unknown } | null)?.code === "ERR_BUFFER_TOO_LARGE"
    ) {
      throw new TelemetryBodyLargerThanDeclaredError(declaredLimit);
    }

    throw error;
  }
}
