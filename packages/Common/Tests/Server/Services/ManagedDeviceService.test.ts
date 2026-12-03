import { afterEach, describe, expect, jest, test } from "@jest/globals";
import ManagedDevice from "../../../Models/DatabaseModels/ManagedDevice";
import ManagedDeviceService, {
  DEVICE_WRITE_BATCH_SIZE,
  ManagedDeviceColumnKind,
  ManagedDeviceColumnsWrite,
  READ_WRITTEN_DEVICE_COLUMNS,
  getDeviceColumnsUpdateSql,
  toDeviceColumnJson,
  toStorableText,
} from "../../../Server/Services/ManagedDeviceService";
import { TableColumnMetadata } from "../../../Types/Database/TableColumn";
import TableColumnType from "../../../Types/Database/TableColumnType";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import type { Mock } from "jest-mock";
import { getMetadataArgsStorage } from "typeorm";
import { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";

/*
 * WHAT A READ CHANGED ON ITS DEVICES, WRITTEN IN A FEW STATEMENTS (#12359).
 *
 * A read of a device management connection wrote each device it changed
 * on its own - a read of the row, then its UPDATE - one after the other,
 * and on Esper every device in service changes every read (its check-in,
 * its battery and memory). updateColumnsOfDevicesWithoutHooks writes them
 * DEVICE_WRITE_BATCH_SIZE at a time, one UPDATE each. These tests mock the
 * query runner (no Postgres; ManagedDeviceWritesPostgres runs the
 * statements against a migrated one) and pin:
 *
 *   - ceil(n / 500) statements for n devices, never one a device;
 *   - each statement naming only the columns its devices change, each
 *     device's changes in JSON, and the columns a read does not write
 *     refused before anything is sent;
 *   - each value as its column keeps it: text cut to the column's width,
 *     with no half of an emoji left on the cut (which Postgres's JSON
 *     refuses) and no NUL, empty text and null clearing the column, whole
 *     numbers, switches, times in ISO 8601 and objects as themselves.
 */

const PROJECT: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");
const CONNECTION: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const CHECK_IN: Date = new Date("2026-12-03T10:15:00.000Z");

type QueryCall = [string, Array<unknown>];

// The query runner's query, as a write sends its statement.
type QueryFunction = (sql: unknown, params: unknown) => Promise<unknown>;

function mockQuery(
  answer: (call: QueryCall) => unknown = () => {
    return [];
  },
): Mock<QueryFunction> {
  const query: Mock<QueryFunction> = jest.fn(
    async (sql: unknown, params: unknown): Promise<unknown> => {
      return answer([sql as string, params as Array<unknown>]);
    },
  );

  jest
    .spyOn(ManagedDeviceService, "getRepository")
    .mockReturnValue({ manager: { query } } as never);

  return query;
}

function deviceId(index: number): string {
  return `00000000-0000-4000-8000-${String(index).padStart(12, "0")}`;
}

// Each statement's devices' changes, read back from the JSON it carries.
function changesOf(call: QueryCall): Array<JSONObject> {
  return (call[1][3] as Array<string>).map((json: string): JSONObject => {
    return JSON.parse(json) as JSONObject;
  });
}

function calls(query: Mock<QueryFunction>): Array<QueryCall> {
  return query.mock.calls as unknown as Array<QueryCall>;
}

async function write(
  writes: Array<ManagedDeviceColumnsWrite>,
): Promise<number> {
  return await ManagedDeviceService.updateColumnsOfDevicesWithoutHooks({
    projectId: PROJECT,
    connectionId: CONNECTION,
    writes,
  });
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a read's changed devices, a few statements at a time", () => {
  test("a fleet of 1,000 whose check-ins all moved is two statements, not one a device", async () => {
    const query: Mock<QueryFunction> = mockQuery();

    await write(
      Array.from(
        { length: 1000 },
        (_value: unknown, index: number): ManagedDeviceColumnsWrite => {
          return { id: deviceId(index), columns: { lastCheckInAt: CHECK_IN } };
        },
      ),
    );

    expect(DEVICE_WRITE_BATCH_SIZE).toBe(500);
    expect(query).toHaveBeenCalledTimes(2);

    for (const call of calls(query)) {
      expect(call[1][0]).toBe(PROJECT.toString());
      expect(call[1][1]).toBe(CONNECTION.toString());
      expect((call[1][2] as Array<string>).length).toBe(500);
      expect(changesOf(call)[0]).toEqual({
        lastCheckInAt: CHECK_IN.toISOString(),
      });
    }

    // Every device once, in order.
    expect(
      calls(query).flatMap((call: QueryCall): Array<string> => {
        return call[1][2] as Array<string>;
      }),
    ).toEqual(
      Array.from({ length: 1000 }, (_value: unknown, index: number): string => {
        return deviceId(index);
      }),
    );
  });

  test("ceil(n / 500) statements: 1 for 1, 1 for 500, 3 for 1,001, none for none", async () => {
    for (const [devices, statements] of [
      [1, 1],
      [500, 1],
      [501, 2],
      [1001, 3],
      [0, 0],
    ] as Array<[number, number]>) {
      const query: Mock<QueryFunction> = mockQuery();

      await write(
        Array.from(
          { length: devices },
          (_value: unknown, index: number): ManagedDeviceColumnsWrite => {
            return { id: deviceId(index), columns: { batteryLevel: 50 } };
          },
        ),
      );

      expect(query).toHaveBeenCalledTimes(statements);
      jest.restoreAllMocks();
    }
  });

  test("a statement names only the columns its devices change, and keeps every other", async () => {
    const query: Mock<QueryFunction> = mockQuery();

    await write([
      { id: deviceId(1), columns: { lastCheckInAt: CHECK_IN } },
      {
        id: deviceId(2),
        columns: { batteryLevel: 41, details: { wifiSignalStrength: -61 } },
      },
    ]);

    const [sql] = calls(query)[0]!;

    expect(sql).toContain(
      `"lastCheckInAt" = CASE WHEN change."columns" ? 'lastCheckInAt'`,
    );
    expect(sql).toContain(
      `"batteryLevel" = CASE WHEN change."columns" ? 'batteryLevel'`,
    );
    expect(sql).toContain(`"details" = CASE WHEN change."columns" ? 'details'`);
    expect(sql).not.toContain(`"deviceName" =`);
    expect(sql).not.toContain(`"osVersion" =`);

    expect(changesOf(calls(query)[0]!)).toEqual([
      { lastCheckInAt: CHECK_IN.toISOString() },
      { batteryLevel: 41, details: { wifiSignalStrength: -61 } },
    ]);
  });

  test("a column a read does not write is refused before anything is sent", async () => {
    const query: Mock<QueryFunction> = mockQuery();

    await expect(
      write([
        { id: deviceId(1), columns: { lastCheckInAt: CHECK_IN } },
        { id: deviceId(2), columns: { inventoryItemId: deviceId(9) } },
      ]),
    ).rejects.toThrow(`A read does not write a device's "inventoryItemId".`);

    await expect(
      write([
        {
          id: deviceId(1),
          columns: { [`deviceName" = 'x'; --`]: "x" },
        },
      ]),
    ).rejects.toThrow("A read does not write a device's");

    expect(query).not.toHaveBeenCalled();
  });

  test("two writes of one device are one, the later's columns over the earlier's", async () => {
    const query: Mock<QueryFunction> = mockQuery();

    await write([
      { id: deviceId(1), columns: { batteryLevel: 80, osVersion: "14" } },
      { id: deviceId(2), columns: { batteryLevel: 10 } },
      { id: deviceId(1), columns: { batteryLevel: 79 } },
    ]);

    expect(calls(query)[0]![1][2]).toEqual([deviceId(1), deviceId(2)]);
    expect(changesOf(calls(query)[0]!)).toEqual([
      { batteryLevel: 79, osVersion: "14" },
      { batteryLevel: 10 },
    ]);
  });

  test("a write with nothing to write sends nothing", async () => {
    const query: Mock<QueryFunction> = mockQuery();

    await write([{ id: deviceId(1), columns: { batteryLevel: undefined } }]);
    await write([]);

    expect(query).not.toHaveBeenCalled();
  });

  test("says how many rows the statements wrote", async () => {
    mockQuery((call: QueryCall): unknown => {
      const ids: Array<string> = call[1][2] as Array<string>;

      // UPDATE ... RETURNING, as TypeORM's query() answers it: [rows, count].
      return [
        ids.map((id: string): JSONObject => {
          return { _id: id };
        }),
        ids.length - 1,
      ];
    });

    expect(
      await write(
        Array.from(
          { length: 600 },
          (_value: unknown, index: number): ManagedDeviceColumnsWrite => {
            return { id: deviceId(index), columns: { providerState: 1 } };
          },
        ),
      ),
    ).toBe(598);
  });
});

describe("each value, as its column keeps it", () => {
  test("text is cut to its column's width, with no half of an emoji on the cut", async () => {
    const query: Mock<QueryFunction> = mockQuery();
    // 99 letters and an emoji: the cut at 100 falls between its two halves.
    const name: string = `${"a".repeat(99)}\u{1F525}`;

    await write([
      {
        id: deviceId(1),
        columns: {
          deviceName: name,
          groupPath: "p".repeat(800),
          alias: "x".repeat(150),
        },
      },
    ]);

    const changes: JSONObject = changesOf(calls(query)[0]!)[0]!;

    expect(changes["deviceName"]).toBe(`${"a".repeat(99)}�`);
    expect((changes["groupPath"] as string).length).toBe(500);
    expect((changes["alias"] as string).length).toBe(100);
    // What Postgres's JSON takes: no lone surrogate escape in the statement.
    expect(calls(query)[0]![1][3] as Array<string>).not.toEqual(
      expect.arrayContaining([expect.stringMatching(/\\ud83d/i)]),
    );
  });

  test("empty text and null clear a column; an absent column is kept", async () => {
    const query: Mock<QueryFunction> = mockQuery();

    await write([
      {
        id: deviceId(1),
        columns: { alias: "", imei: null, batteryLevel: null, details: null },
      },
    ]);

    expect(changesOf(calls(query)[0]!)[0]).toEqual({
      alias: null,
      imei: null,
      batteryLevel: null,
      details: null,
    });
  });

  test("text: numbers written out, NUL taken out, anything else none", () => {
    expect(toDeviceColumnJson(ManagedDeviceColumnKind.Text, "Pixel 8")).toBe(
      "Pixel 8",
    );
    expect(toDeviceColumnJson(ManagedDeviceColumnKind.Text, 14)).toBe("14");
    expect(toDeviceColumnJson(ManagedDeviceColumnKind.Text, "a\u0000b")).toBe(
      "ab",
    );
    expect(toDeviceColumnJson(ManagedDeviceColumnKind.Text, "")).toBeNull();
    expect(toDeviceColumnJson(ManagedDeviceColumnKind.Text, {})).toBeNull();
    expect(toDeviceColumnJson(ManagedDeviceColumnKind.Text, true)).toBeNull();
  });

  test("a whole number, rounded; anything else none", () => {
    expect(toDeviceColumnJson(ManagedDeviceColumnKind.Integer, 87)).toBe(87);
    expect(toDeviceColumnJson(ManagedDeviceColumnKind.Integer, 87.6)).toBe(88);
    expect(toDeviceColumnJson(ManagedDeviceColumnKind.Integer, "60")).toBe(60);
    expect(
      toDeviceColumnJson(ManagedDeviceColumnKind.Integer, Number.NaN),
    ).toBeNull();
    expect(
      toDeviceColumnJson(ManagedDeviceColumnKind.Integer, "full"),
    ).toBeNull();
    expect(toDeviceColumnJson(ManagedDeviceColumnKind.Integer, "")).toBeNull();
  });

  test("a switch, a time in ISO 8601 and an object as itself", () => {
    expect(toDeviceColumnJson(ManagedDeviceColumnKind.Boolean, false)).toBe(
      false,
    );
    expect(
      toDeviceColumnJson(ManagedDeviceColumnKind.Boolean, "true"),
    ).toBeNull();

    expect(toDeviceColumnJson(ManagedDeviceColumnKind.Time, CHECK_IN)).toBe(
      "2026-12-03T10:15:00.000Z",
    );
    expect(
      toDeviceColumnJson(
        ManagedDeviceColumnKind.Time,
        "2026-12-03T11:15:00+01:00",
      ),
    ).toBe("2026-12-03T10:15:00.000Z");
    expect(
      toDeviceColumnJson(ManagedDeviceColumnKind.Time, "yesterday"),
    ).toBeNull();
    expect(toDeviceColumnJson(ManagedDeviceColumnKind.Time, 5)).toBeNull();

    expect(
      toDeviceColumnJson(ManagedDeviceColumnKind.Json, {
        totalRam: "4",
        storageFreeBytes: 1200000000,
        isCharging: true,
        seenAt: CHECK_IN,
        nested: { name: `\u{1F525}`.charAt(0), list: ["a\u0000"] },
        gone: undefined,
        infinite: Number.POSITIVE_INFINITY,
      }),
    ).toEqual({
      totalRam: "4",
      storageFreeBytes: 1200000000,
      isCharging: true,
      seenAt: "2026-12-03T10:15:00.000Z",
      nested: { name: "�", list: ["a"] },
      infinite: null,
    });
    expect(toDeviceColumnJson(ManagedDeviceColumnKind.Json, "{}")).toBeNull();
  });

  test("storable text: a lone half of a pair of either kind becomes U+FFFD; a whole pair is kept", () => {
    expect(toStorableText("\uD83D")).toBe("�");
    expect(toStorableText("\uDD25x")).toBe("�x");
    expect(toStorableText("\u{1F525}")).toBe("\u{1F525}");
    expect(toStorableText("plain")).toBe("plain");
  });
});

describe("the statement", () => {
  test("each kind of column is read out of the JSON as its column's type", () => {
    const sql: string = getDeviceColumnsUpdateSql([
      "deviceName",
      "providerState",
      "isKioskMode",
      "lastCheckInAt",
      "details",
    ]);

    expect(sql).toContain(
      `"deviceName" = CASE WHEN change."columns" ? 'deviceName' THEN change."columns" ->> 'deviceName' ELSE device."deviceName" END`,
    );
    expect(sql).toContain(
      `THEN (change."columns" ->> 'providerState')::integer ELSE device."providerState" END`,
    );
    expect(sql).toContain(
      `THEN (change."columns" ->> 'isKioskMode')::boolean ELSE device."isKioskMode" END`,
    );
    expect(sql).toContain(
      `THEN (change."columns" ->> 'lastCheckInAt')::timestamptz ELSE device."lastCheckInAt" END`,
    );
    expect(sql).toContain(
      `THEN NULLIF(change."columns" -> 'details', 'null'::jsonb) ELSE device."details" END`,
    );
  });

  test("moves the row's updatedAt and version on, as a write through the service does", () => {
    const sql: string = getDeviceColumnsUpdateSql(["batteryLevel"]);

    expect(sql).toContain(`"updatedAt" = now()`);
    expect(sql).toContain(`"version" = device."version" + 1`);
  });

  test("writes only the connection's rows, in its project, that are not deleted", () => {
    const sql: string = getDeviceColumnsUpdateSql(["batteryLevel"]);

    expect(sql).toContain(`FROM unnest($3::uuid[], $4::text[])`);
    expect(sql).toContain(`device."_id" = change."id"`);
    expect(sql).toContain(`device."projectId" = $1`);
    expect(sql).toContain(`device."connectionId" = $2`);
    expect(sql).toContain(`device."deletedAt" IS NULL`);
  });

  test("refuses a column a read does not write", () => {
    expect(() => {
      return getDeviceColumnsUpdateSql(["appCount"]);
    }).toThrow(`A read does not write a device's "appCount".`);
  });

  test("every column a read writes is one the model has, of the kind it is read as", () => {
    const model: ManagedDevice = new ManagedDevice();
    const kindOf: (type: TableColumnType | undefined) => string = (
      type: TableColumnType | undefined,
    ): string => {
      switch (type) {
        case TableColumnType.ShortText:
        case TableColumnType.LongText:
          return ManagedDeviceColumnKind.Text;
        case TableColumnType.Number:
          return ManagedDeviceColumnKind.Integer;
        case TableColumnType.Boolean:
          return ManagedDeviceColumnKind.Boolean;
        case TableColumnType.Date:
          return ManagedDeviceColumnKind.Time;
        case TableColumnType.JSON:
          return ManagedDeviceColumnKind.Json;
        default:
          return `unexpected ${String(type)}`;
      }
    };

    for (const [column, kind] of Object.entries(READ_WRITTEN_DEVICE_COLUMNS)) {
      const metadata: TableColumnMetadata =
        model.getTableColumnMetadata(column);

      expect({ column, kind: kindOf(metadata?.type) }).toEqual({
        column,
        kind,
      });
    }
  });
});

/*
 * The columns a read moves on every device that checked in since the last
 * one: its check-in, and with it its battery, its memory (details), its
 * service's state and its addresses, and every write's updatedAt and
 * version. An UPDATE that changes a column an index names cannot be HOT:
 * it writes an entry into every index on the table and leaves a dead one
 * in each for vacuum - at every read, for every device in service. The
 * index on "lastCheckInAt" went for this (#12359); ManagedDeviceWritesPostgres
 * measures the reads' updates on the migrated table.
 */
describe("the columns a read moves at every read", () => {
  const MOVED_AT_EVERY_READ: ReadonlyArray<string> = [
    "lastCheckInAt",
    "batteryLevel",
    "details",
    "providerState",
    "ipAddresses",
    "updatedAt",
    "version",
  ];

  test("no index of the table names one, so a read's writes of them are HOT", () => {
    const indexes: Array<IndexMetadataArgs> =
      getMetadataArgsStorage().indices.filter(
        (index: IndexMetadataArgs): boolean => {
          return index.target === ManagedDevice;
        },
      );

    // The table's indexes are read: its unique key, among them.
    expect(
      indexes.some((index: IndexMetadataArgs): boolean => {
        return (
          Array.isArray(index.columns) &&
          index.columns.join(",") === "connectionId,providerDeviceId"
        );
      }),
    ).toBe(true);

    for (const index of indexes) {
      const columns: Array<string> = Array.isArray(index.columns)
        ? (index.columns as Array<string>)
        : [];

      expect({
        index: columns.join(","),
        moved: columns.filter((column: string): boolean => {
          return MOVED_AT_EVERY_READ.includes(column);
        }),
      }).toEqual({ index: columns.join(","), moved: [] });
    }
  });
});
