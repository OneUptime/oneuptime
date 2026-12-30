import { describe, expect, test } from "@jest/globals";
import {
  decodeBytes,
  decodeDate,
  decodeField,
  decodeNumber,
  decodeText,
  decodeWireValue,
  encodeBuffer,
  encodeDateTime,
  encodeHashedString,
  encodeObjectId,
  isPlainObject,
  setOwn,
  wireTypeOf,
  WireType,
} from "../src/runtime/Codec";
import { GOLDEN, wireOf } from "./Utils/GoldenWire";

const OBJECT_ID: string = "11111111-1111-4111-8111-111111111111";

describe("what the SDK writes is what Node writes", () => {
  test("a date as a DateTime, to the millisecond, in UTC", () => {
    expect(encodeDateTime(new Date("2026-01-15T12:30:45.123Z"))).toEqual(
      wireOf("DateTime"),
    );
  });

  test("bytes as a Buffer of their values", () => {
    expect(encodeBuffer(Uint8Array.from([0, 1, 2, 255, 65, 66]))).toEqual(
      wireOf("Buffer"),
    );
  });

  test("an id as an ObjectID, and a secret as a HashedString", () => {
    expect(encodeObjectId(OBJECT_ID)).toEqual(wireOf("ObjectID"));
    expect(encodeHashedString("deadbeef")).toEqual(wireOf("HashedString"));
  });

  test("the names it writes are the fixture's", () => {
    for (const type of Object.values(WireType)) {
      expect(GOLDEN.objectTypes).toContain(type);
    }
  });
});

describe("what Node writes reads as plain values", () => {
  test.each([
    ["ObjectID", OBJECT_ID],
    ["Name", "Ada Lovelace"],
    ["Email", "ada@oneuptime.com"],
    ["Phone", "+14155552671"],
    ["Color", "#000000"],
    ["Domain", "oneuptime.com"],
    ["Version", "18.7.0"],
    ["IP", "203.0.113.42"],
    ["Route", "/api/incident"],
    ["URL", "https://oneuptime.com/dashboard?tab=1"],
    ["Hostname", "api.oneuptime.com"],
    ["HashedString", "deadbeef"],
    ["Decimal", 42.5],
    ["PositiveNumber", 7],
    ["Port", 8443],
  ])("%s", (name: string, expected: string | number) => {
    expect(decodeWireValue(wireOf(name))).toBe(expected);
  });

  test("a DateTime as a Date", () => {
    expect(decodeWireValue(wireOf("DateTime"))).toEqual(
      new Date("2026-01-15T12:30:45.123Z"),
    );
  });

  test("a Buffer as a Uint8Array", () => {
    const bytes: unknown = decodeWireValue(wireOf("Buffer"));

    expect(bytes).toBeInstanceOf(Uint8Array);
    expect(Array.from(bytes as Uint8Array)).toEqual([0, 1, 2, 255, 65, 66]);
  });

  test("a document of its own - monitor steps, a recurrence, a dashboard - as it came, to be sent back as it is", () => {
    for (const name of [
      "MonitorSteps",
      "Recurring",
      "RestrictionTimes",
      "DashboardViewConfig",
      "Permission",
    ]) {
      const wire: unknown = wireOf(name);

      expect(decodeWireValue(wire)).toBe(wire);
    }
  });

  test("a value without a type of the wire's as it is", () => {
    const plain: Record<string, unknown> = { a: 1 };

    expect(decodeWireValue(plain)).toBe(plain);
    expect(decodeWireValue("text")).toBe("text");
    expect(decodeWireValue(null)).toBeNull();
  });
});

describe("isPlainObject", () => {
  test("is what JSON makes of an object, and nothing else", () => {
    expect(isPlainObject({})).toBe(true);
    expect(isPlainObject(Object.create(null))).toBe(true);
    expect(isPlainObject(JSON.parse('{"a":1}'))).toBe(true);
    expect(isPlainObject([])).toBe(false);
    expect(isPlainObject(null)).toBe(false);
    expect(isPlainObject(undefined)).toBe(false);
    expect(isPlainObject("{}")).toBe(false);
    expect(isPlainObject(new Date())).toBe(false);
    expect(isPlainObject(new Uint8Array(1))).toBe(false);
    expect(isPlainObject(new (class Thing {})())).toBe(false);
  });
});

describe("setOwn", () => {
  test("sets a key named __proto__ as the object's own, never its prototype", () => {
    const target: Record<string, unknown> = {};

    setOwn(target, "__proto__", { polluted: true });
    setOwn(target, "team", "payments");

    expect(Object.getPrototypeOf(target)).toBe(Object.prototype);
    expect(target["polluted"]).toBeUndefined();
    expect(Object.keys(target)).toEqual(["__proto__", "team"]);
    expect(JSON.stringify(target)).toBe(
      '{"__proto__":{"polluted":true},"team":"payments"}',
    );
  });
});

describe("wireTypeOf", () => {
  test("is the _type of an object that names one", () => {
    expect(wireTypeOf({ _type: "ObjectID", value: OBJECT_ID })).toBe(
      "ObjectID",
    );
    expect(wireTypeOf({ _type: 7 })).toBeUndefined();
    expect(wireTypeOf({ value: 1 })).toBeUndefined();
    expect(wireTypeOf(["ObjectID"])).toBeUndefined();
    expect(wireTypeOf("ObjectID")).toBeUndefined();
  });
});

describe("decodeDate", () => {
  test("reads a DateTime and a date's text; anything else is handed back", () => {
    expect(decodeDate(encodeDateTime(new Date(0)))).toEqual(new Date(0));
    expect(decodeDate("2026-03-01T00:00:00.000Z")).toEqual(
      new Date("2026-03-01T00:00:00.000Z"),
    );
    expect(decodeDate("not a date")).toBe("not a date");
    expect(decodeDate(1700000000000)).toBe(1700000000000);
    expect(decodeDate({ _type: "DateTime", value: "never" })).toBe("never");
  });
});

describe("decodeBytes", () => {
  test("reads a Buffer, a Node Buffer's JSON and a list of bytes", () => {
    expect(
      Array.from(decodeBytes(encodeBuffer(Uint8Array.from([9]))) as Uint8Array),
    ).toEqual([9]);
    expect(
      Array.from(decodeBytes({ type: "Buffer", data: [1, 2] }) as Uint8Array),
    ).toEqual([1, 2]);
    expect(Array.from(decodeBytes([3, 4]) as Uint8Array)).toEqual([3, 4]);
  });

  test("hands back what is not bytes", () => {
    const mixed: Array<unknown> = [1, "2"];

    expect(decodeBytes(mixed)).toBe(mixed);
    expect(decodeBytes("AQI=")).toBe("AQI=");
    expect(decodeBytes({ type: "Other" })).toEqual({ type: "Other" });
  });
});

describe("decodeNumber", () => {
  test("reads a number, its text, and the wire's numbers", () => {
    expect(decodeNumber(5)).toBe(5);
    expect(decodeNumber("4294967296")).toBe(4294967296);
    expect(decodeNumber({ _type: "Decimal", value: "0.25" })).toBe(0.25);
    expect(decodeNumber({ _type: "PositiveNumber", value: 3 })).toBe(3);
    expect(decodeNumber({ _type: "Port", value: 443 })).toBe(443);
  });

  test("hands back what is not a number", () => {
    const id: Record<string, unknown> = { _type: "ObjectID", value: "1" };

    expect(decodeNumber("abc")).toBe("abc");
    expect(decodeNumber("  ")).toBe("  ");
    expect(decodeNumber(id)).toBe(id);
    expect(decodeNumber(true)).toBe(true);
  });
});

describe("decodeText", () => {
  test("reads text, and the wire's text in its type", () => {
    expect(decodeText("plain")).toBe("plain");
    expect(decodeText({ _type: "Email", value: "a@b.co" })).toBe("a@b.co");
  });

  test("hands back a typed value that holds no text, and one of another type", () => {
    const odd: Record<string, unknown> = { _type: "ObjectID", value: 5 };
    const steps: unknown = wireOf("MonitorSteps");

    expect(decodeText(odd)).toBe(odd);
    expect(decodeText(steps)).toBe(steps);
  });
});

describe("decodeField", () => {
  test("reads a field as its descriptor's type says", () => {
    expect(decodeField("Date", encodeDateTime(new Date(5)))).toEqual(
      new Date(5),
    );
    expect(decodeField("Uint8Array", [7])).toEqual(Uint8Array.from([7]));
    expect(decodeField("number", "12")).toBe(12);
    expect(decodeField("string", encodeObjectId(OBJECT_ID))).toBe(OBJECT_ID);
    expect(decodeField("boolean", true)).toBe(true);
  });

  test("hands JSON back as it came, wire types and all, and null as null", () => {
    const document: Record<string, unknown> = {
      at: encodeDateTime(new Date(0)),
    };

    expect(decodeField("JSONValue", document)).toBe(document);
    expect(decodeField("JSONObject", document)).toBe(document);
    expect(decodeField("Array<string>", ["a"])).toEqual(["a"]);
    expect(decodeField("unknown", "state")).toBe("state");
    expect(decodeField("Date", null)).toBeNull();
    expect(decodeField("string", undefined)).toBeUndefined();
  });
});
