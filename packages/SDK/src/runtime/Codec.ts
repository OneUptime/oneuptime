import type { TsTypeName } from "./Descriptor";
import type { JSONObject } from "./Json";

/*
 * OneUptime's wire format for values JSON has no type of its own (Common's
 * Types/JSON.ts and JSONFunctions, ou-wire in Rust): an object naming its
 * type in `_type`, with the value beside it -
 *
 *   {"_type": "ObjectID", "value": "6ee0a2a2-..."}
 *   {"_type": "DateTime", "value": "2026-01-15T12:30:45.123Z"}
 *   {"_type": "Buffer", "value": {"type": "Buffer", "data": [0, 1, 2]}}
 *
 * The API answers with every such value written this way, and reads them so
 * in a request. The SDK hands out and takes plain values - a string, a
 * number, a Date, a Uint8Array - and writes and reads the wire's form here.
 */

// The `_type` names the SDK writes and reads (Common's ObjectType).
export const WireType: {
  readonly ObjectID: "ObjectID";
  readonly DateTime: "DateTime";
  readonly Buffer: "Buffer";
  readonly HashedString: "HashedString";
  readonly Decimal: "Decimal";
  readonly PositiveNumber: "PositiveNumber";
  readonly Port: "Port";
} = {
  ObjectID: "ObjectID",
  DateTime: "DateTime",
  Buffer: "Buffer",
  HashedString: "HashedString",
  Decimal: "Decimal",
  PositiveNumber: "PositiveNumber",
  Port: "Port",
};

/*
 * The values the wire writes as text in `value`, each read as that text:
 * Common's types that hold one string.
 */
const TEXT_WIRE_TYPES: ReadonlySet<string> = new Set<string>([
  WireType.ObjectID,
  WireType.HashedString,
  "Name",
  "Email",
  "Phone",
  "Color",
  "Domain",
  "Version",
  "IP",
  "Route",
  "URL",
  "Hostname",
]);

// The values the wire writes as a number in `value` (a Decimal's as its digits).
const NUMBER_WIRE_TYPES: ReadonlySet<string> = new Set<string>([
  WireType.Decimal,
  WireType.PositiveNumber,
  WireType.Port,
]);

// A plain object: what JSON.parse makes of `{...}`, not a list, a Date or a Uint8Array.
export function isPlainObject(
  value: unknown,
): value is Record<string, unknown> {
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    return false;
  }

  const prototype: unknown = Object.getPrototypeOf(value);

  return prototype === Object.prototype || prototype === null;
}

/*
 * Sets `key` on `target` as its own property. An assignment to a key named
 * "__proto__" would set the object's prototype instead (a record's keys are
 * data: a JSON column's, an attribute's), so every key is defined.
 */
export function setOwn(
  target: Record<string, unknown>,
  key: string,
  value: unknown,
): void {
  Object.defineProperty(target, key, {
    value: value,
    enumerable: true,
    writable: true,
    configurable: true,
  });
}

// The `_type` of a value written in the wire's form, if it is one.
export function wireTypeOf(value: unknown): string | undefined {
  if (!isPlainObject(value)) {
    return undefined;
  }

  const type: unknown = value["_type"];

  return typeof type === "string" ? type : undefined;
}

export function encodeDateTime(date: Date): JSONObject {
  return { _type: WireType.DateTime, value: date.toISOString() };
}

export function encodeBuffer(bytes: Uint8Array): JSONObject {
  return {
    _type: WireType.Buffer,
    value: { type: "Buffer", data: Array.from(bytes) },
  };
}

export function encodeObjectId(id: string): JSONObject {
  return { _type: WireType.ObjectID, value: id };
}

// A secret the server stores hashed (a column marked `hashed`): only this form is hashed.
export function encodeHashedString(text: string): JSONObject {
  return { _type: WireType.HashedString, value: text };
}

// A date the API answered with: its DateTime, or its text. Anything else is handed back as it came.
export function decodeDate(value: unknown): unknown {
  if (wireTypeOf(value) === WireType.DateTime) {
    return decodeDate((value as Record<string, unknown>)["value"]);
  }

  if (typeof value === "string") {
    const date: Date = new Date(value);

    return Number.isNaN(date.getTime()) ? value : date;
  }

  return value;
}

/*
 * Bytes the API answered with: a Buffer in the wire's form, a Node Buffer as
 * JSON writes it ({"type": "Buffer", "data": [...]}), or a list of bytes.
 */
export function decodeBytes(value: unknown): unknown {
  if (wireTypeOf(value) === WireType.Buffer) {
    return decodeBytes((value as Record<string, unknown>)["value"]);
  }

  if (isPlainObject(value) && value["type"] === "Buffer") {
    return decodeBytes(value["data"]);
  }

  if (
    Array.isArray(value) &&
    value.every((byte: unknown): boolean => {
      return typeof byte === "number";
    })
  ) {
    return Uint8Array.from(value as Array<number>);
  }

  return value;
}

/*
 * A number the API answered with: as it is, a Decimal, PositiveNumber or
 * Port in the wire's form, or a number's text (ClickHouse writes a 64-bit
 * number as text).
 */
export function decodeNumber(value: unknown): unknown {
  const type: string | undefined = wireTypeOf(value);

  if (type !== undefined && NUMBER_WIRE_TYPES.has(type)) {
    return decodeNumber((value as Record<string, unknown>)["value"]);
  }

  if (typeof value === "string" && value.trim() !== "") {
    const parsed: number = Number(value);

    return Number.isFinite(parsed) ? parsed : value;
  }

  return value;
}

// Text the API answered with: as it is, or an ObjectID, Email, URL, ... in the wire's form.
export function decodeText(value: unknown): unknown {
  const type: string | undefined = wireTypeOf(value);

  if (type !== undefined && TEXT_WIRE_TYPES.has(type)) {
    const text: unknown = (value as Record<string, unknown>)["value"];

    return typeof text === "string" ? text : value;
  }

  return value;
}

/*
 * A value in the wire's form whose type the SDK knows, read as the plain
 * value; anything else as it came. For a record whose descriptor the client
 * was not given.
 */
export function decodeWireValue(value: unknown): unknown {
  const type: string | undefined = wireTypeOf(value);

  if (type === undefined) {
    return value;
  }

  if (type === WireType.DateTime) {
    return decodeDate(value);
  }

  if (type === WireType.Buffer) {
    return decodeBytes(value);
  }

  if (NUMBER_WIRE_TYPES.has(type)) {
    return decodeNumber(value);
  }

  return decodeText(value);
}

/*
 * A field the API answered with, read as its descriptor's TypeScript type
 * says. JSON - a JSON column, a list column, a monitor's steps - is handed
 * back as it came, so it can be sent back as it is.
 */
export function decodeField(tsType: TsTypeName, value: unknown): unknown {
  if (value === null || value === undefined) {
    return value;
  }

  switch (tsType) {
    case "Date":
      return decodeDate(value);
    case "Uint8Array":
      return decodeBytes(value);
    case "number":
      return decodeNumber(value);
    case "string":
      return decodeText(value);
    default:
      return value;
  }
}
