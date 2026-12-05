import Entities from "../../../Models/DatabaseModels/Index";
import ManagedDevice from "../../../Models/DatabaseModels/ManagedDevice";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import ManagedDeviceService, {
  ManagedDeviceColumnsWrite,
  READ_WRITTEN_DEVICE_COLUMNS,
} from "../../../Server/Services/ManagedDeviceService";
import Select from "../../../Server/Types/Database/Select";
import DeviceManagementReadRunner from "../../../Server/Utils/DeviceManagement/DeviceManagementReadRunner";
import {
  ManagedDeviceFields,
  ManagedDeviceSyncPlan,
} from "../../../Server/Utils/DeviceManagement/ManagedDeviceSync";
import RecordActorType from "../../../Types/Database/RecordActor";
import { ManagedDevicePlatform } from "../../../Types/DeviceManagement/ManagedDevicePlatform";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { DataSource, Logger } from "typeorm";

/*
 * WHAT A READ CHANGED ON ITS DEVICES, WRITTEN ON A REAL, MIGRATED POSTGRES
 * (#12359).
 *
 * ManagedDeviceService.updateColumnsOfDevicesWithoutHooks, the batched
 * write a device management read makes of every device it changed, and
 * createMany, its insert of the devices new to it, run against the
 * migrated ManagedDevice table:
 *
 *   - 1,000 devices whose check-ins moved are two UPDATEs, 1,200 new
 *     devices three INSERTs - never a statement a device;
 *   - each column of each kind lands as the read meant it: text, cut to
 *     its width without half an emoji; a whole number; a switch; a time; an
 *     object; null and empty text clearing a column; a column a device's
 *     changes leave out kept as it was;
 *   - each written row's updatedAt and version move on, as a write
 *     through the service moves them;
 *   - only the connection's rows in its project that are not deleted are
 *     written, whatever IDs a write names;
 *   - on the migrated table - no index on any column a read moves
 *     (1809188823590-DropManagedDeviceLastCheckInAtIndex), half of every
 *     page kept free (1809188823600-SetManagedDeviceFillfactor) - nearly
 *     every update of a fleet's reads is HOT and the table does not grow;
 *     with either migration undone, almost none is.
 *
 * And the one read of a connection's devices a read makes (#12378), which
 * hands the stages after its writes the devices as it wrote them:
 *
 *   - what it holds of each column it wrote is what a read of the row
 *     gives back, for every kind of column and every value a write changes
 *     on its way - devices it created, changed, brought back, marked
 *     removed and purged alike;
 *   - it reads a connection's devices a page at a time along the
 *     connection's unique index, each page from where the last one ended:
 *     no sort, no OFFSET, and no page reads the rows of the pages before it.
 *
 * Opt in with RUN_POSTGRES_MANAGED_DEVICE_WRITES_TESTS=true against a
 * database the registered migrations have been applied to:
 *
 *   RUN_POSTGRES_MANAGED_DEVICE_WRITES_TESTS=true \
 *   MANAGED_DEVICE_WRITES_TEST_DATABASE_HOST=127.0.0.1 \
 *   MANAGED_DEVICE_WRITES_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Services/ManagedDeviceWritesPostgres.test.ts
 *
 * CI runs it in .github/workflows/postgres-schema-drift.yaml, right after
 * that job has applied every registered migration to an empty database. The
 * table is a structure-only clone (LIKE ... INCLUDING ALL; LIKE does not
 * copy the fillfactor, so the test that counts HOT updates sets the
 * migrated one) in a uniquely named schema, first on the search_path, that
 * is dropped afterwards, over one connection, so each statement's counts
 * are flushed before they are read (pg_stat_force_next_flush); every row is
 * synthetic.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_MANAGED_DEVICE_WRITES_TESTS"] === "true"
    ? describe
    : describe.skip;

// A statement TypeORM sent, with what it was sent with.
interface LoggedQuery {
  query: string;
  parameters: Array<unknown>;
}

// Every statement TypeORM sends, so a test can count the ones it made.
class StatementLog implements Logger {
  public statements: Array<string> = [];
  // With their parameters, so a test can ask Postgres how it ran one.
  public queries: Array<LoggedQuery> = [];

  public logQuery(query: string, parameters?: Array<unknown>): void {
    this.statements.push(query);
    this.queries.push({ query, parameters: parameters || [] });
  }

  public logQueryError(_error: string | Error, query: string): void {
    this.statements.push(query);
  }

  public logQuerySlow(_time: number, query: string): void {
    this.statements.push(query);
  }

  public logSchemaBuild(): void {}

  public logMigration(): void {}

  public log(): void {}
}

const SCHEMA_NAME_DASHES: RegExp = /-/g;
// A name in an index's predicate or expressions: quoted, or bare and lower case.
const IDENTIFIER: RegExp = /"(?:[^"]|"")+"|[A-Za-z_][A-Za-z0-9_$]*/g;
const FIRST_CHECK_IN: Date = new Date("2026-12-03T10:00:00.000Z");
const NEXT_CHECK_IN: Date = new Date("2026-12-03T10:14:00.000Z");

interface StoredRow {
  _id: string;
  deviceName: string | null;
  alias: string | null;
  imei: string | null;
  osVersion: string | null;
  groupPath: string | null;
  providerState: number | null;
  batteryLevel: number | null;
  isKioskMode: boolean | null;
  lastCheckInAt: Date | null;
  removedAt: Date | null;
  details: JSONObject | null;
  version: number;
  updatedAt: Date;
  createdByActorType: string | null;
  isInventoryItemArchivedOnRemoval: boolean;
}

describePostgres("a read's device writes, against a migrated Postgres", () => {
  const schema: string = `managed_device_writes_${ObjectID.generate()
    .toString()
    .replace(SCHEMA_NAME_DASHES, "")}`;
  const project: ObjectID = ObjectID.generate();
  const connection: ObjectID = ObjectID.generate();
  const statementLog: StatementLog = new StatementLog();

  let database: DataSource;

  // A device of a connection, as a read would have stored it.
  const addDevice: (setup?: {
    projectId?: ObjectID;
    connectionId?: ObjectID;
    deletedAt?: Date | null;
  }) => Promise<string> = async (
    setup: {
      projectId?: ObjectID;
      connectionId?: ObjectID;
      deletedAt?: Date | null;
    } = {},
  ): Promise<string> => {
    const id: string = ObjectID.generate().toString();

    await database.query(
      `INSERT INTO "ManagedDevice" ("_id", "version", "projectId", "connectionId", "providerDeviceId", "deviceName", "alias", "imei", "osVersion", "providerState", "batteryLevel", "isKioskMode", "lastCheckInAt", "details", "updatedAt", "deletedAt") VALUES ($1, 1, $2, $3, $4, 'ESP-ID-AAAAW', 'Store 12 Kiosk 3', '356938035643809', '13', 1, 87, true, $5, $6, $7, $8)`,
      [
        id,
        (setup.projectId || project).toString(),
        (setup.connectionId || connection).toString(),
        `device-${id}`,
        FIRST_CHECK_IN,
        JSON.stringify({ totalRam: "4", wifiSignalStrength: -55 }),
        new Date("2000-01-01T00:00:00.000Z"),
        setup.deletedAt || null,
      ],
    );

    return id;
  };

  const row: (id: string) => Promise<StoredRow> = async (
    id: string,
  ): Promise<StoredRow> => {
    const rows: Array<StoredRow> = await database.query(
      `SELECT * FROM "ManagedDevice" WHERE "_id" = $1`,
      [id],
    );

    expect(rows.length).toBe(1);
    return rows[0]!;
  };

  const write: (
    writes: Array<ManagedDeviceColumnsWrite>,
  ) => Promise<number> = async (
    writes: Array<ManagedDeviceColumnsWrite>,
  ): Promise<number> => {
    return await ManagedDeviceService.updateColumnsOfDevicesWithoutHooks({
      projectId: project,
      connectionId: connection,
      writes,
    });
  };

  const statementsStartingWith: (prefix: string) => number = (
    prefix: string,
  ): number => {
    return statementLog.statements.filter((statement: string): boolean => {
      return statement.trim().startsWith(prefix);
    }).length;
  };

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host:
        process.env["MANAGED_DEVICE_WRITES_TEST_DATABASE_HOST"] || "localhost",
      port: Number(
        process.env["MANAGED_DEVICE_WRITES_TEST_DATABASE_PORT"] || "5400",
      ),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["MANAGED_DEVICE_WRITES_TEST_DATABASE_NAME"] ||
        process.env["DATABASE_NAME"] ||
        "oneuptimedb",
      entities: Entities,
      schema,
      synchronize: false,
      logging: ["query", "error"],
      logger: statementLog,
      // One connection: a statement's counts are flushed before it answers.
      extra: { options: `-c search_path=${schema},public`, max: 1 },
    });
    await database.initialize();
    await database.query(`CREATE SCHEMA "${schema}"`);
    await database.query(
      `CREATE TABLE "${schema}"."ManagedDevice" (LIKE public."ManagedDevice" INCLUDING ALL)`,
    );
    // Vacuum, when it comes, is not what these count.
    await database.query(
      `ALTER TABLE "${schema}"."ManagedDevice" SET (autovacuum_enabled = false)`,
    );
  });

  beforeEach(() => {
    jest.restoreAllMocks();
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(database);
    statementLog.statements = [];
    statementLog.queries = [];
  });

  afterAll(async () => {
    jest.restoreAllMocks();

    if (database?.isInitialized) {
      await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
      await database.destroy();
    }
  });

  test("1,000 devices whose check-ins moved are written in two UPDATEs, each moving its row's updatedAt and version on", async () => {
    const ids: Array<string> = [];

    for (let index: number = 0; index < 1000; index++) {
      ids.push(await addDevice());
    }

    const before: StoredRow = await row(ids[0]!);
    statementLog.statements = [];

    const written: number = await write(
      ids.map((id: string): ManagedDeviceColumnsWrite => {
        return { id, columns: { lastCheckInAt: NEXT_CHECK_IN } };
      }),
    );

    expect(written).toBe(1000);
    expect(statementsStartingWith(`UPDATE "ManagedDevice"`)).toBe(2);
    // No read of a row before its write: the two UPDATEs are all there is.
    expect(
      statementLog.statements.filter((statement: string): boolean => {
        return statement.includes(`"ManagedDevice"`);
      }).length,
    ).toBe(2);

    const stored: Array<{ count: string }> = await database.query(
      `SELECT count(*) AS "count" FROM "ManagedDevice" WHERE "lastCheckInAt" = $1 AND "version" = 2`,
      [NEXT_CHECK_IN],
    );
    expect(Number(stored[0]!.count)).toBe(1000);

    const after: StoredRow = await row(ids[0]!);

    expect(after.lastCheckInAt).toEqual(NEXT_CHECK_IN);
    expect(after.version).toBe(before.version + 1);
    expect(after.updatedAt.getTime()).toBeGreaterThan(
      before.updatedAt.getTime(),
    );
    // Everything the write did not name is as it was.
    expect(after).toMatchObject({
      deviceName: "ESP-ID-AAAAW",
      alias: "Store 12 Kiosk 3",
      batteryLevel: 87,
      providerState: 1,
      isKioskMode: true,
      details: { totalRam: "4", wifiSignalStrength: -55 },
    });
  });

  test("each kind of column lands as the read meant it, and what a device's changes leave out is kept", async () => {
    const changed: string = await addDevice();
    const other: string = await addDevice();
    // 99 letters and an emoji: the cut at the column's 100 falls inside it.
    const longName: string = `${"a".repeat(99)}\u{1F525}`;

    expect(
      await write([
        {
          id: changed,
          columns: {
            deviceName: longName,
            alias: "",
            imei: null,
            osVersion: "14",
            groupPath: "p".repeat(700),
            providerState: 60,
            batteryLevel: 41.6,
            isKioskMode: false,
            removedAt: null,
            details: {
              totalRam: "4",
              storageFreeBytes: 1200000000,
              name: "Café \u{1F525}",
            },
          },
        },
        { id: other, columns: { details: null, batteryLevel: null } },
      ]),
    ).toBe(2);
    expect(statementsStartingWith(`UPDATE "ManagedDevice"`)).toBe(1);

    expect(await row(changed)).toMatchObject({
      deviceName: `${"a".repeat(99)}�`,
      alias: null,
      imei: null,
      osVersion: "14",
      groupPath: "p".repeat(500),
      providerState: 60,
      batteryLevel: 42,
      isKioskMode: false,
      removedAt: null,
      lastCheckInAt: FIRST_CHECK_IN,
      details: {
        totalRam: "4",
        storageFreeBytes: 1200000000,
        name: "Café \u{1F525}",
      },
    });

    expect(await row(other)).toMatchObject({
      details: null,
      batteryLevel: null,
      deviceName: "ESP-ID-AAAAW",
      osVersion: "13",
      isKioskMode: true,
    });
  });

  test("a device back on the list is no longer removed; one leaving it is marked", async () => {
    const back: string = await addDevice();
    await database.query(
      `UPDATE "ManagedDevice" SET "removedAt" = $2 WHERE "_id" = $1`,
      [back, FIRST_CHECK_IN],
    );

    await write([
      { id: back, columns: { removedAt: null, lastCheckInAt: NEXT_CHECK_IN } },
    ]);

    expect(await row(back)).toMatchObject({
      removedAt: null,
      lastCheckInAt: NEXT_CHECK_IN,
    });
  });

  test("only the connection's rows, in its project and not deleted, are written, whatever IDs a write names", async () => {
    const own: string = await addDevice();
    const otherConnection: string = await addDevice({
      connectionId: ObjectID.generate(),
    });
    const otherProject: string = await addDevice({
      projectId: ObjectID.generate(),
    });
    const deleted: string = await addDevice({
      deletedAt: new Date("2026-12-02T00:00:00.000Z"),
    });

    const written: number = await write(
      [own, otherConnection, otherProject, deleted].map(
        (id: string): ManagedDeviceColumnsWrite => {
          return { id, columns: { batteryLevel: 5 } };
        },
      ),
    );

    expect(written).toBe(1);
    expect((await row(own)).batteryLevel).toBe(5);

    for (const id of [otherConnection, otherProject, deleted]) {
      expect(await row(id)).toMatchObject({ batteryLevel: 87, version: 1 });
    }
  });

  test("1,200 new devices go in as three multi-row INSERTs, created by OneUptime", async () => {
    const newConnection: ObjectID = ObjectID.generate();
    const devices: Array<ManagedDevice> = [];

    for (let index: number = 0; index < 1200; index++) {
      const device: ManagedDevice = new ManagedDevice();
      device.projectId = project;
      device.connectionId = newConnection;
      device.providerDeviceId = `new-${index}`;
      device.deviceName = `ESP-ID-N${index}`;
      device.batteryLevel = 90;
      device.lastCheckInAt = FIRST_CHECK_IN;
      device.details = { totalRam: "4" };
      device.createdByActorType = RecordActorType.System;
      devices.push(device);
    }

    await ManagedDeviceService.createMany({
      items: devices,
      props: { isRoot: true },
    });

    expect(statementsStartingWith(`INSERT INTO`)).toBe(3);

    const stored: Array<StoredRow> = await database.query(
      `SELECT * FROM "ManagedDevice" WHERE "connectionId" = $1 ORDER BY "providerDeviceId"`,
      [newConnection.toString()],
    );

    expect(stored.length).toBe(1200);
    expect(stored[0]).toMatchObject({
      deviceName: "ESP-ID-N0",
      batteryLevel: 90,
      lastCheckInAt: FIRST_CHECK_IN,
      details: { totalRam: "4" },
      version: 1,
      createdByActorType: "System",
      isInventoryItemArchivedOnRemoval: false,
    });
  });

  /*
   * THE DEVICES A READ HANDS ON, AS THE DATABASE HOLDS THEM (#12378).
   *
   * A read reads its connection's devices once, before its writes, and
   * hands the stages after them - apps, Inventory, check-ins - the devices
   * as it wrote them, instead of reading them again. So what it holds of
   * each column has to be what a read of the row gives back.
   */

  // A value as a stage after the plan reads it: a time as a time, an ID as its text.
  const comparable: (value: unknown) => unknown = (value: unknown): unknown => {
    if (value === undefined || value === null) {
      return null;
    }

    if (value instanceof Date) {
      return { time: value.toISOString() };
    }

    if (value instanceof ObjectID) {
      return value.toString();
    }

    return JSON.parse(JSON.stringify(value));
  };

  test("what a read holds of each column it wrote is what a read of the row gives back, and a number its column cannot hold fails no device", async () => {
    const id: string = await addDevice();
    const other: string = await addDevice();
    // Every column a read writes, each with a value its write changes on the way.
    const columns: Record<string, unknown> = {
      platform: ManagedDevicePlatform.Android,
      // 99 letters and an emoji: the cut at the column's 100 falls inside it.
      deviceName: `${"a".repeat(99)}\u{1F525}`,
      alias: "Store\u0000 12",
      serialNumber: "",
      imei: null,
      manufacturer: "Zebra",
      // 60 emoji, 120 UTF-16 units: cut to 100, between two of them.
      brand: "\u{1F525}".repeat(60),
      model: "TC52",
      osVersion: 14,
      buildNumber: "TKQ1.221114.001",
      securityPatchLevel: "2026-11-01",
      agentVersion: 7.95,
      providerState: "60",
      lastCheckInAt: NEXT_CHECK_IN,
      groupId: "g-1",
      groupName: "West",
      groupPath: "p".repeat(700),
      isKioskMode: false,
      batteryLevel: 87.6,
      ipAddresses: "10.0.0.1, 10.0.0.2",
      macAddress: "AA:BB:CC:DD:EE:FF",
      details: {
        totalRam: "4",
        seenAt: NEXT_CHECK_IN,
        gone: undefined,
        name: "Café \u{1F525}",
        list: [1, "x\u0000y", null, 2.5],
        nested: { "k\u0000": -55 },
      },
      provisionedAt: "2026-12-03T11:15:00+01:00",
      removedAt: null,
    };

    // A column added to what a read writes is checked here too.
    expect(Object.keys(columns).sort()).toEqual(
      Object.keys(READ_WRITTEN_DEVICE_COLUMNS).sort(),
    );

    expect(
      await write([
        { id, columns },
        { id: other, columns: { providerState: 3000000000, batteryLevel: 12 } },
      ]),
    ).toBe(2);

    const select: Select<ManagedDevice> = {};

    for (const column of Object.keys(READ_WRITTEN_DEVICE_COLUMNS)) {
      (select as Record<string, boolean>)[column] = true;
    }

    const read: (deviceId: string) => Promise<Record<string, unknown>> = async (
      deviceId: string,
    ): Promise<Record<string, unknown>> => {
      const devices: Array<ManagedDevice> = await ManagedDeviceService.findBy({
        query: { _id: deviceId },
        select,
        skip: 0,
        limit: 1,
        props: { isRoot: true },
      });

      expect(devices.length).toBe(1);
      return devices[0] as unknown as Record<string, unknown>;
    };

    const readBack: Record<string, unknown> = await read(id);
    const held: Record<string, unknown> =
      ManagedDeviceService.toStoredDeviceColumns(columns);

    for (const column of Object.keys(READ_WRITTEN_DEVICE_COLUMNS)) {
      expect({ column, value: comparable(held[column]) }).toEqual({
        column,
        value: comparable(readBack[column]),
      });
    }

    // Not taken on trust: each change on the way is there.
    expect(readBack).toMatchObject({
      deviceName: `${"a".repeat(99)}�`,
      alias: "Store 12",
      serialNumber: null,
      osVersion: "14",
      brand: "\u{1F525}".repeat(50),
      agentVersion: "7.95",
      providerState: 60,
      batteryLevel: 88,
      groupPath: "p".repeat(500),
      provisionedAt: new Date("2026-12-03T10:15:00.000Z"),
      details: {
        totalRam: "4",
        seenAt: NEXT_CHECK_IN.toISOString(),
        name: "Café \u{1F525}",
        list: [1, "xy", null, 2.5],
        nested: { k: -55 },
      },
    });

    // Its batch was written: the number no integer column holds is none.
    expect(await read(other)).toMatchObject({
      providerState: null,
      batteryLevel: 12,
    });
  });

  // A device's columns as a service says them, as the plan carries them.
  const fieldsOf: (
    fields: Partial<ManagedDeviceFields>,
  ) => ManagedDeviceFields = (
    fields: Partial<ManagedDeviceFields>,
  ): ManagedDeviceFields => {
    return {
      platform: ManagedDevicePlatform.Android,
      deviceName: "ESP-ID-NEW",
      alias: "",
      serialNumber: "R9KT30N",
      imei: "",
      manufacturer: "Samsung",
      brand: "samsung",
      model: "SM-T290",
      osVersion: "13",
      buildNumber: "",
      securityPatchLevel: "",
      agentVersion: "",
      providerState: 1,
      groupId: "",
      groupName: "",
      groupPath: "",
      isKioskMode: true,
      batteryLevel: 90,
      ipAddresses: "",
      macAddress: "",
      provisionedAt: null,
      details: {},
      ...fields,
    };
  };

  test("the devices a read hands on after its writes are the rows a read of them gives back: new, changed, back, removed and purged", async () => {
    const fleet: ObjectID = ObjectID.generate();
    const now: Date = new Date("2026-12-03T10:30:00.000Z");
    const kept: string = await addDevice({ connectionId: fleet });
    const changed: string = await addDevice({ connectionId: fleet });
    const back: string = await addDevice({ connectionId: fleet });
    const leaving: string = await addDevice({ connectionId: fleet });
    const purged: string = await addDevice({ connectionId: fleet });
    await addDevice();

    await database.query(
      `UPDATE "ManagedDevice" SET "removedAt" = $2 WHERE "_id" = $1`,
      [back, FIRST_CHECK_IN],
    );
    await database.query(
      `UPDATE "ManagedDevice" SET "removedAt" = $2 WHERE "_id" = $1`,
      [purged, new Date(now.getTime() - 40 * 24 * 60 * 60 * 1000)],
    );

    const stored: Array<ManagedDevice> = await DeviceManagementReadRunner[
      "loadDevices"
    ]({ projectId: project, connectionId: fleet });

    expect(stored.length).toBe(5);

    const plan: ManagedDeviceSyncPlan = {
      creates: [
        {
          providerDeviceId: "new-1",
          fields: fieldsOf({
            deviceName: `${"b".repeat(99)}\u{1F525}`,
            alias: "Lobby\u0000 2",
            serialNumber: "",
            batteryLevel: 40.5,
            providerState: 3000000000,
            groupPath: "q".repeat(600),
            provisionedAt: new Date("2026-01-02T03:04:05.678Z"),
            details: {
              seenAt: NEXT_CHECK_IN,
              name: "Café \u{1F525}",
              memory: { free: 2048, unit: "MB\u0000" },
            } as unknown as JSONObject,
          }),
          lastCheckInAt: NEXT_CHECK_IN,
        },
        {
          providerDeviceId: "new-2",
          fields: fieldsOf({
            platform: null,
            isKioskMode: null,
            batteryLevel: null,
            providerState: null,
          }),
          lastCheckInAt: null,
        },
      ],
      updates: [
        {
          id: changed,
          providerDeviceId: `device-${changed}`,
          changes: {
            deviceName: `${"c".repeat(99)}\u{1F525}`,
            alias: "",
            imei: "",
            groupPath: "p".repeat(700),
            batteryLevel: 41.6,
            providerState: 60,
            isKioskMode: false,
            provisionedAt: new Date("2026-01-02T03:04:05.678Z"),
            details: {
              seenAt: NEXT_CHECK_IN,
              name: "Kiosk\u0000 \u{1F525}",
            } as unknown as JSONObject,
            lastCheckInAt: NEXT_CHECK_IN,
          },
          isCounted: true,
          isBack: false,
        },
        {
          id: back,
          providerDeviceId: `device-${back}`,
          changes: { removedAt: null, lastCheckInAt: NEXT_CHECK_IN },
          isCounted: false,
          isBack: true,
        },
      ],
      removals: [leaving],
      purges: [purged],
    };

    const handed: Array<ManagedDevice> = await DeviceManagementReadRunner[
      "applyDevicePlan"
    ]({ projectId: project, connectionId: fleet, plan, stored, now });

    const findBy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      ManagedDeviceService,
      "findBy",
    );
    const reread: Array<ManagedDevice> = await DeviceManagementReadRunner[
      "loadDevices"
    ]({ projectId: project, connectionId: fleet });
    // Every column the read loads, which is every column a stage after it reads.
    const columns: Array<string> = Object.keys(
      (findBy.mock.calls[0]![0] as { select: JSONObject }).select,
    );

    expect(columns.length).toBeGreaterThan(30);

    const idsOf: (devices: Array<ManagedDevice>) => Array<string> = (
      devices: Array<ManagedDevice>,
    ): Array<string> => {
      return devices.map((device: ManagedDevice): string => {
        return device._id!.toString();
      });
    };

    // The purged one gone, the rest - the new ones among them - in _id order.
    expect(reread.length).toBe(6);
    expect(idsOf(reread)).not.toContain(purged);
    expect(idsOf(reread)).toEqual(expect.arrayContaining([kept, leaving]));
    expect(idsOf(handed)).toEqual(idsOf(reread));

    for (let index: number = 0; index < reread.length; index++) {
      const asHanded: Record<string, unknown> = handed[
        index
      ] as unknown as Record<string, unknown>;
      const asRead: Record<string, unknown> = reread[
        index
      ] as unknown as Record<string, unknown>;

      for (const column of columns) {
        expect({
          device: reread[index]!.providerDeviceId,
          column,
          value: comparable(asHanded[column]),
        }).toEqual({
          device: reread[index]!.providerDeviceId,
          column,
          value: comparable(asRead[column]),
        });
      }
    }

    const byDevice: Map<string, ManagedDevice> = new Map<string, ManagedDevice>(
      reread.map((device: ManagedDevice): [string, ManagedDevice] => {
        return [device.providerDeviceId!, device];
      }),
    );

    // Not taken on trust: each change on the way is there.
    expect(byDevice.get("new-1")).toMatchObject({
      deviceName: `${"b".repeat(99)}�`,
      alias: "Lobby 2",
      serialNumber: null,
      batteryLevel: 41,
      providerState: null,
      groupPath: "q".repeat(500),
      lastCheckInAt: NEXT_CHECK_IN,
      removedAt: null,
      isInventoryItemArchivedOnRemoval: false,
      details: {
        seenAt: NEXT_CHECK_IN.toISOString(),
        memory: { free: 2048, unit: "MB" },
      },
    });
    expect(byDevice.get("new-2")).toMatchObject({
      platform: null,
      isKioskMode: null,
      lastCheckInAt: null,
    });
    expect(byDevice.get(`device-${changed}`)).toMatchObject({
      deviceName: `${"c".repeat(99)}�`,
      alias: null,
      imei: null,
      batteryLevel: 42,
      details: { name: "Kiosk \u{1F525}" },
    });
    expect(byDevice.get(`device-${back}`)).toMatchObject({ removedAt: null });
    expect(byDevice.get(`device-${leaving}`)).toMatchObject({ removedAt: now });
  });

  /*
   * A CONNECTION'S DEVICES, A PAGE AT A TIME ALONG ITS INDEX (#12378).
   *
   * Each page reads past the last page's last device along the
   * connection's unique index ("connectionId", "providerDeviceId"), which
   * holds the rows in the order the page asks for: it starts at its place
   * in the index and reads no row of the pages before it. Postgres sorts
   * only the tie-break on _id the service adds to every order (an
   * Incremental Sort, each device a group of its own), or, once few rows
   * are left, the rows left. An OFFSET page in _id order reads every row
   * before it too - so a fleet read in pages that way reads rows by the
   * square of its size.
   *
   * The table here is small enough that Postgres would read it whole
   * rather than look anything up; on a table of every project's devices
   * the index is the cheaper way, so the plans are asked for with a whole
   * read of the table ruled out.
   */
  interface PlanNode {
    "Node Type": string;
    "Index Name"?: string;
    "Index Cond"?: string;
    "Actual Rows"?: number;
    "Actual Loops"?: number;
    "Rows Removed by Filter"?: number;
    Plans?: Array<PlanNode>;
  }

  // Every node of how Postgres ran a statement.
  const ranAs: (
    query: string,
    parameters: Array<unknown>,
  ) => Promise<Array<PlanNode>> = async (
    query: string,
    parameters: Array<unknown>,
  ): Promise<Array<PlanNode>> => {
    await database.query("SET enable_seqscan = off");

    try {
      const result: Array<{ "QUERY PLAN": Array<{ Plan: PlanNode }> }> =
        await database.query(
          `EXPLAIN (ANALYZE, FORMAT JSON) ${query}`,
          parameters,
        );
      const nodes: Array<PlanNode> = [];
      const visit: (node: PlanNode) => void = (node: PlanNode): void => {
        nodes.push(node);

        for (const child of node.Plans || []) {
          visit(child);
        }
      };

      visit(result[0]!["QUERY PLAN"][0]!.Plan);
      return nodes;
    } finally {
      await database.query("RESET enable_seqscan");
    }
  };

  // The rows a scan read: those it gave, and those it read past.
  const rowsRead: (node: PlanNode) => number = (node: PlanNode): number => {
    return (
      ((node["Actual Rows"] || 0) + (node["Rows Removed by Filter"] || 0)) *
      (node["Actual Loops"] || 1)
    );
  };

  test("a connection's devices are read a page at a time along its index, each from where the last ended: every row read about once, where OFFSET pages read rows by the square of the fleet", async () => {
    const walked: ObjectID = ObjectID.generate();
    const neighbour: ObjectID = ObjectID.generate();
    const DEVICES: number = 2500;
    const OTHER_DEVICES: number = 17500;
    const PAGE: number = 100;

    // 2,500 devices of the connection among 17,500 of another, IDs in no order.
    await database.query(
      `INSERT INTO "ManagedDevice" ("_id", "version", "projectId", "connectionId", "providerDeviceId", "updatedAt")
       SELECT gen_random_uuid(), 1, $1::uuid, (CASE WHEN g % 8 = 0 THEN $2 ELSE $3 END)::uuid, 'device-' || md5(g::text), now()
         FROM generate_series(1, $4::int) AS g`,
      [
        project.toString(),
        walked.toString(),
        neighbour.toString(),
        DEVICES + OTHER_DEVICES,
      ],
    );
    // And 10 of its own deleted, which no page gives.
    await database.query(
      `INSERT INTO "ManagedDevice" ("_id", "version", "projectId", "connectionId", "providerDeviceId", "updatedAt", "deletedAt")
       SELECT gen_random_uuid(), 1, $1::uuid, $2::uuid, 'deleted-' || g, now(), now()
         FROM generate_series(1, 10) AS g`,
      [project.toString(), walked.toString()],
    );
    await database.query(`ANALYZE "${schema}"."ManagedDevice"`);

    const indexes: Array<{ name: string }> = await database.query(
      `SELECT indexname AS "name" FROM pg_indexes
        WHERE schemaname = $1 AND tablename = 'ManagedDevice'
          AND indexdef LIKE '%UNIQUE%("connectionId", "providerDeviceId")%'`,
      [schema],
    );

    expect(indexes.length).toBe(1);

    statementLog.queries = [];
    const seen: Array<string> = [];
    const count: number = await ManagedDeviceService.forEachDeviceOfConnection({
      projectId: project,
      connectionId: walked,
      select: { _id: true },
      pageSize: PAGE,
      onPage: (devices: Array<ManagedDevice>): void => {
        for (const device of devices) {
          seen.push(device.providerDeviceId!);
        }
      },
    });

    expect(count).toBe(DEVICES);
    expect(new Set(seen).size).toBe(DEVICES);
    expect(
      seen.every((providerDeviceId: string): boolean => {
        return providerDeviceId.startsWith("device-");
      }),
    ).toBe(true);
    // Hex after a shared prefix: its text order in any collation.
    expect(seen).toEqual([...seen].sort());

    const pages: Array<LoggedQuery> = statementLog.queries.filter(
      (logged: LoggedQuery): boolean => {
        return (
          logged.query.trim().startsWith("SELECT") &&
          logged.query.includes(`"ManagedDevice"`)
        );
      },
    );

    // 25 full pages, and the one after the last, which finds none.
    expect(pages).toHaveLength(DEVICES / PAGE + 1);

    let rowsReadByPages: number = 0;

    for (let index: number = 0; index < pages.length; index++) {
      const page: LoggedQuery = pages[index]!;

      expect(page.query).not.toMatch(/OFFSET\s+[1-9]/i);
      expect(page.query).toMatch(new RegExp(`LIMIT ${PAGE}\\b`));

      if (index > 0) {
        // From where the last page ended.
        expect(page.parameters).toContain(seen[index * PAGE - 1]);
      }

      const nodes: Array<PlanNode> = await ranAs(page.query, page.parameters);
      const scans: Array<PlanNode> = nodes.filter((node: PlanNode): boolean => {
        return node["Index Name"] === indexes[0]!.name;
      });

      // Read from the connection's index, from the page's place in it on.
      expect(scans).toHaveLength(1);

      if (index > 0) {
        expect(scans[0]!["Index Cond"]).toMatch(
          /"providerDeviceId"\)?(::text)? > /,
        );
      }

      rowsReadByPages += rowsRead(scans[0]!);
    }

    // The same pages by OFFSET in _id order, as each read paged before.
    let rowsReadByOffset: number = 0;

    for (let index: number = 0; index < pages.length; index++) {
      const nodes: Array<PlanNode> = await ranAs(
        `SELECT "_id" FROM "ManagedDevice"
          WHERE "projectId" = $1 AND "connectionId" = $2 AND "deletedAt" IS NULL
          ORDER BY "_id" ASC LIMIT ${PAGE} OFFSET ${index * PAGE}`,
        [project.toString(), walked.toString()],
      );

      rowsReadByOffset += Math.max(
        ...nodes
          .filter((node: PlanNode): boolean => {
            return node["Node Type"].endsWith("Scan");
          })
          .map(rowsRead),
      );
    }

    // eslint-disable-next-line no-console
    console.info(
      `${DEVICES} devices of a connection among ${OTHER_DEVICES} of another, ${pages.length} pages of ${PAGE}: ${rowsReadByPages} rows read along the connection's index; ${rowsReadByOffset} by OFFSET in _id order.`,
    );

    /*
     * Every row of the connection read about once - none before a page's
     * place in the index - where OFFSET pages read rows by the square of
     * the fleet.
     */
    expect(rowsReadByPages).toBeLessThanOrEqual(2 * (DEVICES + 10));
    expect(rowsReadByOffset).toBeGreaterThan(10 * (DEVICES + 10));
  });

  /*
   * A FLEET'S READS, COUNTED FROM THE TABLE'S STATISTICS.
   *
   * A first read inserts the fleet, in the order the service lists it; each
   * read after moves every device's check-in, battery and memory, 500
   * devices to a statement, in the same order - so one statement rewrites
   * every row on each page it touches. An update is HOT when no index names
   * a column it changes and the new version fits on the row's page.
   */
  const FLEET: number = 2000;
  const READS: number = 4;
  const READ_INTERVAL_MS: number = 15 * 60 * 1000;

  // The columns a read moves on every device that checked in since the last.
  const MOVED_AT_EVERY_READ: ReadonlyArray<string> = [
    "lastCheckInAt",
    "batteryLevel",
    "details",
    "providerState",
    "ipAddresses",
    "updatedAt",
    "version",
  ];

  interface UpdateCounts {
    updated: number;
    hotUpdated: number;
  }

  interface FleetReads {
    perRead: Array<UpdateCounts>;
    pagesAfterInsert: number;
    pagesAfterReads: number;
  }

  /*
   * What Esper reports of a device beside its columns: its memory and
   * signal move at every read, its size does not (every number keeps its
   * count of digits), so a new version needs the room its old one had.
   */
  const detailsAtRead: (device: number, read: number) => JSONObject = (
    device: number,
    read: number,
  ): JSONObject => {
    return {
      hardware: "qcom",
      modelNumber: "I-Series 4",
      basebandVersion: "MPSS.HI.4.3.1",
      kernelVersion: "5.10.168-android12-9-00001",
      agentVersionCode: 80000764,
      networkType: "WIFI",
      wifiSsid: "store-wifi",
      wifiSignalStrength: -50 - ((device + read) % 20),
      totalRam: "4",
      totalStorage: "64",
      memoryUnits: "GB",
      availableRam: 2000 + ((device * 7 + read) % 1000),
      availableStorage: 31000 + ((device * 13 + read) % 1000),
      operatingSystem: "ANDROID",
      timezone: "America/Chicago",
    };
  };

  const countsOfClone: () => Promise<UpdateCounts> =
    async (): Promise<UpdateCounts> => {
      await database.query("SELECT pg_stat_force_next_flush()");
      await database.query("SELECT pg_stat_clear_snapshot()");
      const stored: Array<UpdateCounts> = await database.query(
        `SELECT pg_stat_get_tuples_updated(c."oid")::int AS "updated",
                pg_stat_get_tuples_hot_updated(c."oid")::int AS "hotUpdated"
           FROM pg_class c
          WHERE c."oid" = $1::regclass`,
        [`"${schema}"."ManagedDevice"`],
      );
      return stored[0]!;
    };

  const pagesOfClone: () => Promise<number> = async (): Promise<number> => {
    const stored: Array<{ pages: string }> = await database.query(
      `SELECT (pg_relation_size($1::regclass) / current_setting('block_size')::int)::text AS "pages"`,
      [`"${schema}"."ManagedDevice"`],
    );
    return Number(stored[0]!.pages);
  };

  // The room the migrations keep on the table's pages; null for the default of 100.
  const migratedFillfactor: () => Promise<number | null> = async (): Promise<
    number | null
  > => {
    const stored: Array<{ reloptions: Array<string> | null }> =
      await database.query(
        `SELECT reloptions FROM pg_class WHERE oid = 'public."ManagedDevice"'::regclass`,
      );
    const option: string | undefined = (stored[0]?.reloptions || []).find(
      (candidate: string): boolean => {
        return candidate.startsWith("fillfactor=");
      },
    );
    return option ? Number(option.split("=")[1]) : null;
  };

  const readsOfAFleet: () => Promise<FleetReads> =
    async (): Promise<FleetReads> => {
      await database.query(`TRUNCATE "${schema}"."ManagedDevice"`);

      const devices: Array<ManagedDevice> = [];

      for (let index: number = 0; index < FLEET; index++) {
        const number: string = String(index).padStart(5, "0");
        const device: ManagedDevice = new ManagedDevice();
        device.projectId = project;
        device.connectionId = connection;
        device.providerDeviceId = `fleet-${number}`;
        device.deviceName = `ESP-ID-${number}`;
        device.alias = `Store ${index % 400} Kiosk ${index % 7}`;
        device.serialNumber = `R9KT30${number}`;
        device.osVersion = "13";
        device.buildNumber = "TKQ1.221114.001";
        device.groupName = "West";
        device.groupPath = "All Devices/Stores/West";
        device.providerState = 1;
        device.batteryLevel = 90;
        device.lastCheckInAt = FIRST_CHECK_IN;
        device.details = detailsAtRead(index, 0);
        device.createdByActorType = RecordActorType.System;
        devices.push(device);
      }

      const ids: Array<string> = (
        await ManagedDeviceService.createMany({
          items: devices,
          props: { isRoot: true },
        })
      ).map((device: ManagedDevice): string => {
        return device._id!;
      });
      const pagesAfterInsert: number = await pagesOfClone();
      const perRead: Array<UpdateCounts> = [];

      for (let read: number = 1; read <= READS; read++) {
        const before: UpdateCounts = await countsOfClone();

        expect(
          await write(
            ids.map((id: string, index: number): ManagedDeviceColumnsWrite => {
              return {
                id,
                columns: {
                  lastCheckInAt: new Date(
                    FIRST_CHECK_IN.getTime() + read * READ_INTERVAL_MS,
                  ),
                  batteryLevel: 90 - read,
                  details: detailsAtRead(index, read),
                },
              };
            }),
          ),
        ).toBe(FLEET);

        const after: UpdateCounts = await countsOfClone();
        perRead.push({
          updated: after.updated - before.updated,
          hotUpdated: after.hotUpdated - before.hotUpdated,
        });
      }

      return {
        perRead,
        pagesAfterInsert,
        pagesAfterReads: await pagesOfClone(),
      };
    };

  test("on the migrated table a fleet's reads are HOT updates and the table does not grow; with either migration undone, almost none is", async () => {
    // Half of each page kept free, and no index on what a read moves.
    expect(await migratedFillfactor()).toBe(50);

    const indexes: Array<{
      name: string;
      columns: Array<string> | null;
      predicate: string | null;
      expressions: string | null;
    }> = await database.query(
      `SELECT ic.relname AS name,
              (SELECT array_agg(a.attname::text ORDER BY k.position)
                 FROM unnest(i.indkey) WITH ORDINALITY AS k(attnum, position)
                 JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.attnum
              ) AS columns,
              pg_get_expr(i.indpred, i.indrelid) AS predicate,
              pg_get_expr(i.indexprs, i.indrelid) AS expressions
         FROM pg_index i
         JOIN pg_class ic ON ic.oid = i.indexrelid
        WHERE i.indrelid = 'public."ManagedDevice"'::regclass`,
    );

    expect(indexes.length).toBeGreaterThan(0);

    for (const index of indexes) {
      // Postgres quotes a name with capitals in it, and only such a name.
      const named: Array<string> = [
        ...(index.columns || []),
        ...(
          `${index.predicate || ""} ${index.expressions || ""}`.match(
            IDENTIFIER,
          ) || []
        ).map((identifier: string): string => {
          return identifier.startsWith('"')
            ? identifier.slice(1, -1).split('""').join('"')
            : identifier;
        }),
      ];

      expect({
        index: index.name,
        moved: MOVED_AT_EVERY_READ.filter((column: string): boolean => {
          return named.includes(column);
        }),
      }).toEqual({ index: index.name, moved: [] });
    }

    await database.query(
      `ALTER TABLE "${schema}"."ManagedDevice" SET (fillfactor = 50)`,
    );
    const migrated: FleetReads = await readsOfAFleet();

    // As before 1809188823590: lastCheckInAt indexed, with the room kept.
    await database.query(
      `CREATE INDEX "managed_device_check_in" ON "${schema}"."ManagedDevice" ("lastCheckInAt")`,
    );
    const indexed: FleetReads = await readsOfAFleet();
    await database.query(`DROP INDEX "${schema}"."managed_device_check_in"`);

    // As before 1809188823600: nothing a read moves indexed, every page packed.
    await database.query(
      `ALTER TABLE "${schema}"."ManagedDevice" RESET (fillfactor)`,
    );
    const packed: FleetReads = await readsOfAFleet();

    const described: (label: string, reads: FleetReads) => string = (
      label: string,
      reads: FleetReads,
    ): string => {
      return `${label}: ${reads.perRead
        .map((counts: UpdateCounts): string => {
          return `${counts.hotUpdated}/${counts.updated}`;
        })
        .join(
          ", ",
        )} HOT, ${reads.pagesAfterInsert} pages after the insert, ${reads.pagesAfterReads} after the reads`;
    };
    // eslint-disable-next-line no-console
    console.info(
      `${READS} reads of ${FLEET} devices, 500 to a statement, no vacuum. ${[
        described(
          "migrated (fillfactor 50, lastCheckInAt not indexed)",
          migrated,
        ),
        described("fillfactor 50, lastCheckInAt indexed", indexed),
        described("fillfactor 100, lastCheckInAt not indexed", packed),
      ].join("; ")}.`,
    );

    /*
     * Every update of the first read HOT: the insert left the room. A later
     * read's update finds it once the page is pruned of the last read's old
     * versions, which no transaction older than them may still see. From
     * the third read, a page the insert filled to the very edge of its half
     * has room for all its rows' new versions but one - by then it also
     * keeps a pointer to each row's newest version - so that row moves to
     * another page, once, and its page has room from then on (3 of 2,000
     * here). The table stays as big as the insert left it.
     */
    expect(migrated.perRead[0]).toEqual({ updated: FLEET, hotUpdated: FLEET });
    for (const counts of migrated.perRead) {
      expect(counts.updated).toBe(FLEET);
      expect(counts.hotUpdated / counts.updated).toBeGreaterThanOrEqual(0.95);
    }
    expect(migrated.pagesAfterReads).toBeLessThanOrEqual(
      Math.ceil(migrated.pagesAfterInsert * 1.05),
    );

    // An index on the check-in makes every update write every index.
    for (const counts of indexed.perRead) {
      expect(counts).toEqual({ updated: FLEET, hotUpdated: 0 });
    }

    // Without the room, nearly every update moves its row to another page.
    for (const counts of packed.perRead) {
      expect(counts.updated).toBe(FLEET);
      expect(counts.hotUpdated / counts.updated).toBeLessThan(0.25);
    }
    expect(packed.pagesAfterReads).toBeGreaterThan(packed.pagesAfterInsert * 2);
    expect(packed.pagesAfterReads).toBeGreaterThan(migrated.pagesAfterReads);
  });
});
