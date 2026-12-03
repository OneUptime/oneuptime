import { JSONObject } from "Common/Types/JSON";

/*
 * Lives apart from TelemetryQueueService (which exports it as it always
 * did) so the compatible endpoints' translation threads can load it
 * without the queue: CompatibleTranslation serializes with it whenever a
 * plain JSON.stringify would not give the same text.
 */

/*
 * What serialized JSON looks like when a Buffer (its toJSON) or a non-empty
 * Uint8Array (an index map) went in. Inside a string, a quote is escaped,
 * so neither can match a value's text. When a plain JSON.stringify gives
 * text this does not match, the replacer would have given the same text,
 * unless an empty Uint8Array (written as {}) or a plain object shaped like
 * a Buffer's JSON with its keys the other way round went in. Used by
 * CompatibleTranslation and by the queue for bodies flagged as plain JSON
 * (#12283).
 */
export const BINARY_JSON: RegExp = /\{"(?:type":"Buffer","data":\[|0":)/;

/*
 * JSON.stringify replacer that rewrites binary values to base64
 * strings. The gRPC entry point hands us proto-loader output where
 * `bytes` fields (traceId / spanId / profileId / ...) are Buffers;
 * a plain stringify would serialize those as `{"type":"Buffer",
 * "data":[...]}` which the downstream ingest services cannot read.
 * protobufjs' `.toJSON()` (the deferred-decode path) emits base64
 * for bytes fields, so converting here keeps both producer paths
 * byte-for-byte compatible for the worker.
 *
 * Exported for tests. Must be a `function` (not an arrow function):
 * JSON.stringify invokes the replacer with `this` bound to the object
 * or array holding the property, which is what lets us reach the
 * pre-toJSON value below.
 */
export function binaryToBase64Replacer(
  this: unknown,
  key: string,
  value: unknown,
): unknown {
  /*
   * JSON.stringify calls Buffer.prototype.toJSON BEFORE the replacer,
   * so by the time `value` arrives a Buffer has already been reshaped
   * into { type: "Buffer", data: [one JS number per byte] }. The
   * ORIGINAL value is still reachable as this[key], so detect binary
   * there and emit base64 straight from the original bytes. That skips
   * ever touching the per-byte number array — previously every
   * traceId / spanId was reshaped into that array and then
   * re-materialized into a second Buffer just to emit the same base64.
   */
  const originalValue: unknown = (this as Record<string, unknown>)?.[key];

  if (Buffer.isBuffer(originalValue)) {
    return originalValue.toString("base64");
  }

  /*
   * Plain Uint8Arrays have no toJSON (so `value` here IS the original)
   * and would serialize as index maps. Wrap as a zero-copy Buffer VIEW
   * over the same memory to emit base64 — Buffer.from(u8) would copy.
   */
  if (originalValue instanceof Uint8Array) {
    return Buffer.from(
      originalValue.buffer,
      originalValue.byteOffset,
      originalValue.byteLength,
    ).toString("base64");
  }

  /*
   * Legacy fallback, kept for exact behavior parity: a producer-supplied
   * PLAIN object already shaped like Buffer JSON ({ type: "Buffer",
   * data: [...] }) was converted to base64 by the previous
   * implementation even though it never was a real Buffer. Real Buffers
   * never reach this check — they returned above — so this costs the
   * hot path nothing.
   */
  if (
    value &&
    typeof value === "object" &&
    (value as JSONObject)["type"] === "Buffer" &&
    Array.isArray((value as JSONObject)["data"])
  ) {
    return Buffer.from((value as { data: Array<number> }).data).toString(
      "base64",
    );
  }

  /*
   * Second half of the parity fallback: a value can also REACH here as a
   * Uint8Array/Buffer without the holder having held one — when a custom
   * toJSON on the original returned binary (JSON.stringify calls toJSON
   * once and does not re-invoke it on the result). The legacy replacer
   * base64'd that too. Ordinary Buffers / Uint8Arrays never get here —
   * they matched `originalValue` above.
   */
  if (value instanceof Uint8Array) {
    return Buffer.from(
      value.buffer,
      value.byteOffset,
      value.byteLength,
    ).toString("base64");
  }

  return value;
}
