import protobuf from "protobufjs";
import path from "path";
import { JSONObject } from "Common/Types/JSON";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import InventoryItem, {
  ResourceEntityRef,
} from "Common/Server/Utils/Telemetry/TelemetryEntity";
import TelemetryBodyStore from "./TelemetryBodyStore";
import OtlpWireDecoder from "./OtlpWireDecoder";
import {
  IS_ZSTD_DECOMPRESSION_AVAILABLE,
  OtelPayloadEncoding,
  decompressOtelPayload,
} from "./OtelPayloadDecompression";

/*
 * Undoing a body's content coding, and its ceilings, live in
 * OtelPayloadDecompression (which the compatible endpoints' translation
 * threads load without this module's Redis client); exported from here as
 * they always were.
 */
export {
  gunzipAsync,
  MAX_DECOMPRESSED_OTLP_BODY_BYTES,
  MAX_ZSTD_WINDOW_LOG,
  TelemetryBodyLargerThanDeclaredError,
} from "./OtelPayloadDecompression";
export type { OtelPayloadEncoding } from "./OtelPayloadDecompression";

/*
 * Shared OTel protobuf decoders. We previously decoded payloads inside
 * the Express request middleware before responding to the client,
 * which blocked the event loop on every ingest call (large batches
 * spent 50-150ms of unbroken sync CPU on protobuf decode + toJSON).
 * Decoding now happens in the BullMQ worker — both sides import this
 * module so the proto definitions only load once per process.
 */

const PROTO_DIR: string = path.resolve(
  __dirname,
  "..",
  "ProtoFiles",
  "OTel",
  "v1",
);

const LogsProto: protobuf.Root = protobuf.loadSync(
  path.join(PROTO_DIR, "logs.proto"),
);
const TracesProto: protobuf.Root = protobuf.loadSync(
  path.join(PROTO_DIR, "traces.proto"),
);
const MetricsProto: protobuf.Root = protobuf.loadSync(
  path.join(PROTO_DIR, "metrics.proto"),
);
const ProfilesProto: protobuf.Root = protobuf.loadSync(
  path.join(PROTO_DIR, "profiles.proto"),
);

const LogsData: protobuf.Type = LogsProto.lookupType("LogsData");
const TracesData: protobuf.Type = TracesProto.lookupType("TracesData");
const MetricsData: protobuf.Type = MetricsProto.lookupType("MetricsData");
const ProfilesData: protobuf.Type = ProfilesProto.lookupType("ProfilesData");

export interface OtelDecodedPayload {
  body: JSONObject;
  // The body's size with its content coding undone.
  decodedBytes: number | null;
}

/*
 * A queued batch whose body was gone when its worker came to it: the body's
 * TTL in Valkey ran out while the job waited (TelemetryBodyStore). Nothing of
 * the batch can be stored. It used to decode as an empty body, and the job
 * then completed as if the batch had been stored - a 2xx'd batch dropped
 * without a trace. Now the job fails for good, saying so, and the loss is
 * recorded for the monitors (ProcessTelemetry).
 */
export class TelemetryBodyMissingError extends Error {
  public readonly bodyKey: string;

  public constructor(bodyKey: string) {
    super(
      `The queued telemetry body ${bodyKey} was gone when its worker came to it (its time to live in Valkey ran out while the job waited). The batch cannot be stored.`,
    );
    this.name = "TelemetryBodyMissingError";
    this.bodyKey = bodyKey;
  }
}

// Whether `err` is a TelemetryBodyMissingError (by name, across module copies).
export function isTelemetryBodyMissing(err: unknown): boolean {
  return (
    err instanceof TelemetryBodyMissingError ||
    (err as { name?: unknown } | null)?.name === "TelemetryBodyMissingError"
  );
}

export enum OtelPayloadFormat {
  Protobuf = "protobuf",
  Json = "json",
}

/*
 * HTTP content codings the OTLP/HTTP endpoints accept, keyed by the
 * lowercased coding name. GH#3978: Datadog's recommended Collector config
 * (the exporter a migrating customer re-points at us) sets
 * `compression: zstd`, and before this every such batch was answered 200,
 * stored as if uncompressed and then failed to decode in the worker.
 *
 *   - "x-gzip" is gzip (RFC 9110 section 8.4.1.3).
 *   - "deflate" and "zlib" are both what the OpenTelemetry Collector's
 *     confighttp sends for `compression: deflate` / `compression: zlib`: it
 *     writes the configured name verbatim as the Content-Encoding and
 *     compresses both with Go's compress/zlib, i.e. RFC 1950 zlib-wrapped
 *     deflate. Some HTTP clients send raw RFC 1951 deflate under "deflate"
 *     instead - a long-standing ambiguity of that coding - so the decoder
 *     accepts either framing.
 */
const CONTENT_CODINGS: ReadonlyMap<string, OtelPayloadEncoding> = new Map<
  string,
  OtelPayloadEncoding
>([
  ["gzip", "gzip"],
  ["x-gzip", "gzip"],
  ["deflate", "deflate"],
  ["zlib", "deflate"],
  ...(IS_ZSTD_DECOMPRESSION_AVAILABLE
    ? ([["zstd", "zstd"]] as Array<[string, OtelPayloadEncoding]>)
    : []),
]);

/*
 * The canonical content-coding names, for the 415 message and its
 * Accept-Encoding header (RFC 9110 section 15.5.16). The aliases above are
 * accepted but not advertised.
 */
export const SUPPORTED_OTLP_CONTENT_ENCODINGS: ReadonlyArray<string> = [
  "gzip",
  "deflate",
  ...(IS_ZSTD_DECOMPRESSION_AVAILABLE ? ["zstd"] : []),
];

function protoTypeForProduct(productType: ProductType): protobuf.Type | null {
  switch (productType) {
    case ProductType.Traces:
      return TracesData;
    case ProductType.Logs:
      return LogsData;
    case ProductType.Metrics:
      return MetricsData;
    case ProductType.Profiles:
      return ProfilesData;
    default:
      return null;
  }
}

export default class OtelPayloadDecoder {
  /*
   * Decode a previously-enqueued raw OTel payload into a plain JS
   * object matching the OTel data model (resourceSpans / resourceLogs
   * / resourceMetrics / resourceProfiles).
   *
   * The body is fetched from Redis via TelemetryBodyStore using the
   * `bodyKey` written at enqueue time — see TelemetryQueueService
   * for the producer side. We READ but do NOT delete here; the worker
   * deletes the body only after the job succeeds (so a transient-failure
   * retry can re-read it). A body that is missing (its TTL elapsed before
   * the worker got to it) throws TelemetryBodyMissingError: the batch is
   * lost, and saying so is the worker's job - decoding it as an empty body
   * let the job complete as if it had been stored.
   *
   * `maxDecodedBytes`: the size a coded body declared, which the worker
   * reserved its decode bytes for (#12284). The body inflates no further:
   * past it, TelemetryBodyLargerThanDeclaredError. Absent, the ceiling.
   */
  public static async decodeFromQueue(input: {
    productType: ProductType;
    format: OtelPayloadFormat;
    encoding: OtelPayloadEncoding;
    bodyKey: string;
    maxDecodedBytes?: number | undefined;
  }): Promise<JSONObject> {
    const decoded: OtelDecodedPayload =
      await OtelPayloadDecoder.decodeFromQueueMeasured(input);

    return decoded.body;
  }

  /*
   * decodeFromQueue, with the size of the body once its content coding is
   * undone: what an ingestion budget counts, so the worker can settle a
   * compressed body that was counted on arrival at an estimate
   * (TelemetryIngestionBudget.reconcile). A body that is gone (its TTL
   * elapsed) throws TelemetryBodyMissingError, as decodeFromQueue does.
   */
  public static async decodeFromQueueMeasured(input: {
    productType: ProductType;
    format: OtelPayloadFormat;
    encoding: OtelPayloadEncoding;
    bodyKey: string;
    maxDecodedBytes?: number | undefined;
  }): Promise<OtelDecodedPayload> {
    const raw: Buffer = await OtelPayloadDecoder.readDecompressed(input);

    return {
      body: OtelPayloadDecoder.parseDecompressed({
        raw: raw,
        format: input.format,
        productType: input.productType,
      }),
      decodedBytes: raw.length,
    };
  }

  /*
   * A queued body that is JSON but no OTLP export - a staged syslog, Fluent,
   * security events or Kubernetes cost batch (#12279) - parsed as it was
   * stored, with its size once its coding is undone. A body that is gone
   * throws TelemetryBodyMissingError, as decodeFromQueue does.
   */
  public static async decodeJsonFromQueue(input: {
    encoding: OtelPayloadEncoding;
    bodyKey: string;
  }): Promise<{ body: unknown; decodedBytes: number }> {
    const raw: Buffer = await OtelPayloadDecoder.readDecompressed(input);

    return {
      body: JSON.parse(raw.toString("utf-8")) as unknown,
      decodedBytes: raw.length,
    };
  }

  // A queued body read back and its content coding undone.
  private static async readDecompressed(input: {
    encoding: OtelPayloadEncoding;
    bodyKey: string;
    maxDecodedBytes?: number | undefined;
  }): Promise<Buffer> {
    if (!input.bodyKey) {
      throw new Error("OtelPayloadDecoder: bodyKey is required");
    }

    const stored: Buffer | null = await TelemetryBodyStore.readBody(
      input.bodyKey,
    );
    if (!stored) {
      // Body expired (TTL) before the worker got to it: the batch is lost.
      throw new TelemetryBodyMissingError(input.bodyKey);
    }

    return await OtelPayloadDecoder.decompress(
      stored,
      input.encoding,
      input.maxDecodedBytes,
    );
  }

  // Parse a body whose content coding is undone: JSON, or the signal's protobuf.
  private static parseDecompressed(input: {
    raw: Buffer;
    format: OtelPayloadFormat;
    productType: ProductType;
  }): JSONObject {
    const raw: Buffer = input.raw;

    if (input.format === OtelPayloadFormat.Json) {
      return JSON.parse(raw.toString("utf-8")) as JSONObject;
    }

    const protoType: protobuf.Type | null = protoTypeForProduct(
      input.productType,
    );
    if (!protoType) {
      throw new Error(
        `OtelPayloadDecoder: no proto type for product ${input.productType}`,
      );
    }

    /*
     * The plain object `protoType.decode(raw).toJSON()` gives - what the
     * ingest services read (resourceSpans / resourceLogs / resourceMetrics
     * / resourceProfiles) - read in one pass, without protobufjs' message
     * objects, long.js and toObject (OtlpWireDecoder). The Buffer is handed
     * over as-is: protobufjs' Reader has a Buffer fast path, so copying the
     * payload into a fresh Uint8Array would only add an allocation and a
     * memcpy. The `as unknown as` cast is type-level only - Buffer IS a
     * Uint8Array at runtime, but our pinned @types/node predates TypeScript
     * 5.7's generic typed arrays.
     */
    return OtlpWireDecoder.decode(protoType, raw as unknown as Uint8Array);
  }

  /*
   * Undo the body's content coding. Output is capped at
   * MAX_DECOMPRESSED_OTLP_BODY_BYTES whatever the coding, and zstd's window
   * at MAX_ZSTD_WINDOW_LOG. An encoding this build does not know throws
   * instead of falling through to "none": parsing compressed bytes as
   * protobuf or JSON can only fail later with a less useful error, and
   * silently treating an unknown coding as identity is how GH#3978's zstd
   * batches were lost. With `maxDecodedBytes`, capped at that instead
   * (decompressOtelPayload, #12284).
   */
  public static async decompress(
    raw: Buffer,
    encoding: OtelPayloadEncoding,
    maxDecodedBytes?: number | undefined,
  ): Promise<Buffer> {
    return await decompressOtelPayload(raw, encoding, maxDecodedBytes);
  }

  /*
   * Map an OTLP/HTTP request's Content-Encoding header to the queue's
   * decode vocabulary, or null when the body is coded in a way the worker
   * cannot undo. Null is the signal to refuse the request at admission (see
   * OtelRequestMiddleware.parseBody), before its body is stored or queued.
   *
   * Codings are case-insensitive and trimmed. Absent, empty and "identity"
   * all mean uncompressed ("identity" is also dropped from a list, since it
   * is a no-op). More than one real coding is refused even when every one of
   * them is supported: "gzip, zstd" means zstd was applied on top of gzip,
   * and the worker undoes exactly one. An array (hand-built header maps) is
   * read as the comma-joined list, which is also how Node folds a repeated
   * Content-Encoding header.
   */
  public static encodingFromContentEncoding(
    contentEncoding: string | Array<string> | undefined,
  ): OtelPayloadEncoding | null {
    const headerValue: string = Array.isArray(contentEncoding)
      ? contentEncoding.join(",")
      : contentEncoding ?? "";

    const codings: Array<string> = headerValue
      .split(",")
      .map((coding: string) => {
        return coding.trim().toLowerCase();
      })
      .filter((coding: string) => {
        return coding.length > 0 && coding !== "identity";
      });

    if (codings.length === 0) {
      return "none";
    }

    if (codings.length > 1) {
      return null;
    }

    // A Map, not an object literal: "constructor" must not resolve.
    return CONTENT_CODINGS.get(codings[0]!) ?? null;
  }

  /**
   * Surface OTLP `Resource.entity_refs` from a decoded resource envelope
   * as typed refs for `InventoryItem.extractEntities`. `decodeFromQueue`
   * already emits them — the proto defines `entity_refs` and protobufjs'
   * `.toJSON()` camelCases it to `entityRefs`; OTLP/JSON payloads carry
   * `entityRefs` natively — so this only normalizes the raw JSON shape.
   * Returns [] when the producer emitted no refs (the heuristic
   * extraction path).
   */
  public static getEntityRefsFromResource(
    resource: JSONObject | null | undefined,
  ): Array<ResourceEntityRef> {
    return InventoryItem.parseEntityRefs(
      resource ? resource["entityRefs"] : undefined,
    );
  }

  /*
   * Length-delimited OTLP metrics, one message after another, each led by
   * its size as a varint - how a CloudWatch metric stream in OpenTelemetry
   * 1.0 writes a Firehose record (ExportMetricsServiceRequest has
   * MetricsData's one field, so it decodes as one). Each message as the
   * plain object a protobuf body decodes to (`.toJSON()`, as
   * decodeFromQueue). Throws on bytes that are not that.
   */
  public static decodeDelimitedMetrics(raw: Buffer): Array<JSONObject> {
    return OtlpWireDecoder.decodeAllDelimited(
      MetricsData,
      raw as unknown as Uint8Array,
    );
  }

  public static formatFromContentType(
    contentType: string | undefined,
  ): OtelPayloadFormat {
    if (
      contentType &&
      (contentType.includes("application/x-protobuf") ||
        contentType.includes("application/protobuf"))
    ) {
      return OtelPayloadFormat.Protobuf;
    }
    return OtelPayloadFormat.Json;
  }
}
