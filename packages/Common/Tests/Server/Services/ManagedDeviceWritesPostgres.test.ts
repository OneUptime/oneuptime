import Entities from "../../../Models/DatabaseModels/Index";
import ManagedDevice from "../../../Models/DatabaseModels/ManagedDevice";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import ManagedDeviceService, {
  ManagedDeviceColumnsWrite,
} from "../../../Server/Services/ManagedDeviceService";
import RecordActorType from "../../../Types/Database/RecordActor";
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
 *     written, whatever IDs a write names.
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
 * table is a structure-only clone (LIKE ... INCLUDING ALL) in a uniquely
 * named schema, first on the search_path, that is dropped afterwards; every
 * row is synthetic.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_MANAGED_DEVICE_WRITES_TESTS"] === "true"
    ? describe
    : describe.skip;

// Every statement TypeORM sends, so a test can count the ones it made.
class StatementLog implements Logger {
  public statements: Array<string> = [];

  public logQuery(query: string): void {
    this.statements.push(query);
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
      extra: { options: `-c search_path=${schema},public` },
    });
    await database.initialize();
    await database.query(`CREATE SCHEMA "${schema}"`);
    await database.query(
      `CREATE TABLE "${schema}"."ManagedDevice" (LIKE public."ManagedDevice" INCLUDING ALL)`,
    );
  });

  beforeEach(() => {
    jest.restoreAllMocks();
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(database);
    statementLog.statements = [];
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
});
