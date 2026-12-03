import {
  getChangedColumns,
  isSamePostureFacts,
  isSameStoredValue,
  isSeenSince,
  withoutReadAt,
} from "../../../../Server/Utils/DataSecurity/RowChanges";
import DataStore from "../../../../Models/DatabaseModels/DataStore";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import { describe, expect, test } from "@jest/globals";

/*
 * Whether a write would change a row (RowChanges): discovery and the cloud
 * reads write only the columns whose value the row does not hold already
 * (#12346, #12363). A value is compared as Postgres gives it back - an id
 * as an ObjectID, a bigint as text, JSON with its keys in jsonb's order -
 * and never taken for the same when it is not: a column wrongly taken for
 * the same would be left wrong, while one wrongly taken for changed is only
 * written again.
 */

const ID: string = "11111111-1111-4111-8111-111111111111";
const TIME: Date = new Date("2026-10-27T12:00:00.000Z");

describe("isSameStoredValue", () => {
  test("an id is the same id however it is held", () => {
    expect(isSameStoredValue(new ObjectID(ID), new ObjectID(ID))).toBe(true);
    expect(isSameStoredValue(new ObjectID(ID), ID)).toBe(true);
    expect(
      isSameStoredValue(
        new ObjectID(ID),
        new ObjectID("22222222-2222-4222-8222-222222222222"),
      ),
    ).toBe(false);
  });

  test("a time is the same moment to the millisecond, whether held as a time or as text", () => {
    expect(isSameStoredValue(TIME, new Date(TIME.getTime()))).toBe(true);
    expect(isSameStoredValue(TIME, TIME.toISOString())).toBe(true);
    expect(isSameStoredValue(TIME.toISOString(), TIME)).toBe(true);
    expect(isSameStoredValue(TIME, "2026-10-27T13:00:00+01:00")).toBe(true);
    expect(isSameStoredValue(TIME, new Date(TIME.getTime() + 1))).toBe(false);
    expect(isSameStoredValue(TIME, "not a time")).toBe(false);
    expect(isSameStoredValue(TIME, null)).toBe(false);
  });

  test("a bigint read back as text is the same number", () => {
    expect(isSameStoredValue(1048576, "1048576")).toBe(true);
    expect(isSameStoredValue(0, "0")).toBe(true);
    expect(isSameStoredValue(1048576, "1048577")).toBe(false);
    // Empty text is no number, never zero.
    expect(isSameStoredValue(0, "")).toBe(false);
    expect(isSameStoredValue(0, "  ")).toBe(false);
    expect(isSameStoredValue(42, 42)).toBe(true);
  });

  test("JSON is the same whatever the order of its keys, a key whose value is undefined being absent", () => {
    expect(
      isSameStoredValue(
        {
          team: "growth",
          env: "prod",
          nested: { b: 1, a: [1, { y: 2, x: 1 }] },
        },
        {
          env: "prod",
          nested: { a: [1, { x: 1, y: 2 }], b: 1 },
          team: "growth",
        },
      ),
    ).toBe(true);
    expect(
      isSameStoredValue(
        { readAt: "x", deletionProtection: undefined },
        {
          readAt: "x",
        },
      ),
    ).toBe(true);
    // An array's order is its own: never sorted.
    expect(isSameStoredValue(["a", "b"], ["b", "a"])).toBe(false);
    // An undefined item of a list is written as null.
    expect(isSameStoredValue([undefined], [null])).toBe(true);
    expect(
      isSameStoredValue({ team: "growth" }, { team: "growth", x: 1 }),
    ).toBe(false);
    expect(isSameStoredValue({}, null)).toBe(false);
    expect(isSameStoredValue({ a: null }, {})).toBe(false);
  });

  test("nothing is nothing, whether undefined or null; false is not nothing", () => {
    expect(isSameStoredValue(null, undefined)).toBe(true);
    expect(isSameStoredValue(undefined, null)).toBe(true);
    expect(isSameStoredValue(false, null)).toBe(false);
    expect(isSameStoredValue(false, false)).toBe(true);
    expect(isSameStoredValue(true, "true")).toBe(false);
    expect(isSameStoredValue("", null)).toBe(false);
  });

  test("a number JSON cannot hold is stored as null", () => {
    expect(isSameStoredValue({ size: Number.NaN }, { size: null })).toBe(true);
    expect(isSameStoredValue({ size: Infinity }, { size: null })).toBe(true);
    expect(isSameStoredValue(new Date("not a time"), null)).toBe(true);
  });
});

describe("getChangedColumns", () => {
  test("only the columns whose value the row does not hold, as they would be written", () => {
    const row: DataStore = new DataStore(new ObjectID(ID));
    row.name = "orders-db";
    row.region = "us-east-1";
    row.cloudTags = { env: "prod" };
    row.lastActivityAt = TIME;

    expect(
      getChangedColumns({
        wanted: {
          name: "orders-db",
          region: "eu-west-1",
          cloudTags: { env: "prod" },
          lastActivityAt: new Date(TIME.getTime()),
          sizeInBytes: 10,
        },
        row,
      }),
    ).toEqual({ region: "eu-west-1", sizeInBytes: 10 });
  });

  test("a column the source leaves undefined is never a change; one it sets to null is", () => {
    const row: DataStore = new DataStore(new ObjectID(ID));
    row.region = "us-east-1";

    expect(
      getChangedColumns({
        wanted: { region: undefined, providerResourceId: null } as JSONObject,
        row,
      }),
    ).toEqual({});
    expect(
      getChangedColumns({ wanted: { region: null } as JSONObject, row }),
    ).toEqual({ region: null });
  });

  test("a column with a rule of its own is decided by it", () => {
    const row: DataStore = new DataStore(new ObjectID(ID));
    row.posture = { readAt: "2026-10-26T00:00:00.000Z", encryptedAtRest: true };

    const later: JSONObject = {
      readAt: "2026-10-27T00:00:00.000Z",
      encryptedAtRest: true,
    };

    expect(getChangedColumns({ wanted: { posture: later }, row })).toEqual({
      posture: later,
    });
    expect(
      getChangedColumns({
        wanted: { posture: later },
        row,
        compare: { posture: isSamePostureFacts },
      }),
    ).toEqual({});
  });
});

describe("withoutReadAt and isSamePostureFacts", () => {
  test("a posture's facts, without when they were read", () => {
    const posture: JSONObject = { readAt: "x", encryptedAtRest: true };

    expect(withoutReadAt(posture)).toEqual({ encryptedAtRest: true });
    // The posture itself is left as it was.
    expect(posture).toEqual({ readAt: "x", encryptedAtRest: true });
    expect(withoutReadAt(null)).toBeNull();
    expect(withoutReadAt(undefined)).toBeUndefined();
    expect(withoutReadAt(["readAt"])).toEqual(["readAt"]);
  });

  test("two readings of the same facts are the same; a fact that moved, or none at all, is not", () => {
    expect(
      isSamePostureFacts(
        {
          readAt: "2026-10-27T00:00:00.000Z",
          publicRead: false,
          logging: null,
        },
        {
          logging: null,
          publicRead: false,
          readAt: "2026-10-20T00:00:00.000Z",
        },
      ),
    ).toBe(true);
    expect(
      isSamePostureFacts(
        { readAt: "a", publicRead: true },
        { readAt: "a", publicRead: false },
      ),
    ).toBe(false);
    expect(isSamePostureFacts({ readAt: "a" }, null)).toBe(false);
    expect(isSamePostureFacts(null, undefined)).toBe(true);
  });
});

describe("isSeenSince", () => {
  test("a row marked seen at or after the time was seen since; one before, or never, was not", () => {
    const since: Date = new Date(TIME.getTime() - 60 * 60 * 1000);

    expect(isSeenSince(TIME, since)).toBe(true);
    expect(isSeenSince(since, since)).toBe(true);
    expect(isSeenSince(TIME.toISOString(), since)).toBe(true);
    expect(isSeenSince(new Date(since.getTime() - 1), since)).toBe(false);
    expect(isSeenSince(null, since)).toBe(false);
    expect(isSeenSince(undefined, since)).toBe(false);
    expect(isSeenSince("not a time", since)).toBe(false);
  });
});
