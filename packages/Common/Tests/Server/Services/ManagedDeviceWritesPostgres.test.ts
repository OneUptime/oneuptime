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
 *     written, whatever IDs a write names;
 *   - on the migrated table - no index on any column a read moves
 *     (1809188823590-DropManagedDeviceLastCheckInAtIndex), half of every
 *     page kept free (1809188823600-SetManagedDeviceFillfactor) - nearly
 *     every update of a fleet's reads is HOT and the table does not grow;
 *     with either migration undone, almost none is.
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
