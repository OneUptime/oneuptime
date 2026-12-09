import { describe, expect, test } from "@jest/globals";
import {
  DATA_MIGRATED_BY_FIELD,
  SCHEMA_MIGRATIONS_AHEAD_FIELD,
  getMigrationsAhead,
  isRecordedVersion,
  migratedByRecordName,
  newestSchemaMigrationTimestamp,
  readMigratedByAhead,
  readSchemaMigrationsAhead,
} from "../../../../Server/Utils/InstanceHealth/MigrationsAhead";

/*
 * Migrations a newer OneUptime applied (#12775): recorded in the database,
 * not shipped in this build, and later than its newest - after a rollback.
 * Read from the rows the migrations status reads anyway.
 */

const DEFINED: Array<string> = [
  "InitialMigration1717605043663",
  "AddArchiveToResources1782600000000",
  "AddRecordCreatedBy1809187400000",
];

const NEWEST: number = 1809187400000;

describe("readSchemaMigrationsAhead", () => {
  test("names none where the database has exactly what this build ships, or less", () => {
    expect(
      readSchemaMigrationsAhead({
        definedNames: DEFINED,
        rows: DEFINED.map((name: string) => {
          return { name: name, timestamp: name.slice(-13) };
        }),
      }),
    ).toEqual([]);

    expect(
      readSchemaMigrationsAhead({
        definedNames: DEFINED,
        rows: [{ name: DEFINED[0]!, timestamp: "1717605043663" }],
      }),
    ).toEqual([]);
  });

  test("names the migrations a newer build applied, oldest first", () => {
    expect(
      readSchemaMigrationsAhead({
        definedNames: DEFINED,
        rows: [
          ...DEFINED.map((name: string) => {
            return { name: name, timestamp: name.slice(-13) };
          }),
          { name: "AddMonitorNotes1809300000000", timestamp: "1809300000000" },
          { name: "AddProbeRegion1809250000000", timestamp: 1809250000000 },
        ],
      }),
    ).toEqual(["AddProbeRegion1809250000000", "AddMonitorNotes1809300000000"]);
  });

  test("a migration a later build dropped or renamed is older than this build's newest, and never makes it look behind", () => {
    expect(
      readSchemaMigrationsAhead({
        definedNames: DEFINED,
        rows: [
          { name: "RenamedSinceThen1790000000000", timestamp: "1790000000000" },
          { name: "MigrationName1727103023745", timestamp: null },
        ],
      }),
    ).toEqual([]);
  });

  test("reads the time from the name where the row has none", () => {
    expect(
      readSchemaMigrationsAhead({
        definedNames: DEFINED,
        rows: [{ name: "AddLater1809400000000", timestamp: null }],
      }),
    ).toEqual(["AddLater1809400000000"]);
  });

  test("names none where this build's own names carry no time", () => {
    expect(
      readSchemaMigrationsAhead({
        definedNames: ["NoTimeHere"],
        rows: [{ name: "AddLater1809400000000", timestamp: "1809400000000" }],
      }),
    ).toEqual([]);
  });
});

describe("the record of the version that ran the migrations", () => {
  test("names the version and the newest schema migration it ships", () => {
    expect(newestSchemaMigrationTimestamp(DEFINED)).toBe(NEWEST);
    expect(
      migratedByRecordName({ schemaTimestamp: NEWEST, version: " 14.0.110 " }),
    ).toBe("MigratedBy:1809187400000:14.0.110");
  });

  test("is none for a build that does not know its version, or a name DataMigrations cannot hold", () => {
    for (const version of ["", "unknown", " Unknown ", null, undefined]) {
      expect(isRecordedVersion(version)).toBe(false);
      expect(
        migratedByRecordName({ schemaTimestamp: NEWEST, version: version }),
      ).toBe(null);
    }

    expect(
      migratedByRecordName({ schemaTimestamp: null, version: "14.0.110" }),
    ).toBe(null);
    expect(
      migratedByRecordName({
        schemaTimestamp: NEWEST,
        version: "x".repeat(100),
      }),
    ).toBe(null);
  });
});

describe("readMigratedByAhead", () => {
  test("names the newest version ahead of this build that ran here, and since when", () => {
    expect(
      readMigratedByAhead({
        definedNames: DEFINED,
        rows: [
          // This build's own record, and an older one's: not ahead.
          {
            name: "MigratedBy:1809187400000:14.0.100",
            executedAt: "2026-11-01T10:00:00.000Z",
          },
          {
            name: "MigratedBy:1782600000000:13.0.8",
            executedAt: "2026-12-03T10:00:00.000Z",
          },
          {
            name: "MigratedBy:1809300000000:14.0.110",
            executedAt: new Date("2026-12-02T09:30:00.000Z"),
          },
          {
            name: "MigratedBy:1809250000000:14.0.105",
            executedAt: "2026-11-20T08:00:00.000Z",
          },
          // A job's done marker, run at any time.
          {
            name: "ClearStoredLogScreenshots:Alert",
            executedAt: "2026-12-04T00:00:00.000Z",
          },
        ],
      }),
    ).toEqual({ version: "14.0.110", at: "2026-12-02T09:30:00.000Z" });
  });

  test("is none where no version ahead of this one recorded it", () => {
    expect(
      readMigratedByAhead({
        definedNames: DEFINED,
        rows: [
          {
            name: "MigratedBy:1809187400000:14.0.100",
            executedAt: "2026-11-01T10:00:00.000Z",
          },
          { name: "MigratedBy:1809300000000:14.0.110", executedAt: null },
          {
            name: "MigratedBy:1809300000000:unknown",
            executedAt: "2026-12-02",
          },
          { name: "AddDefaultGlobalConfig", executedAt: "2026-12-02" },
        ],
      }),
    ).toBe(null);
  });
});

describe("getMigrationsAhead", () => {
  test("is none in a normal state, and where PostgreSQL did not answer", () => {
    expect(
      getMigrationsAhead({
        postgres: { connected: true, [SCHEMA_MIGRATIONS_AHEAD_FIELD]: [] },
        dataMigrations: { connected: true, [DATA_MIGRATED_BY_FIELD]: null },
      }),
    ).toBe(null);
    expect(
      getMigrationsAhead({
        postgres: { connected: false, [SCHEMA_MIGRATIONS_AHEAD_FIELD]: ["A"] },
        dataMigrations: null,
      }),
    ).toBe(null);
    expect(getMigrationsAhead({ postgres: {}, dataMigrations: {} })).toBe(null);
    expect(
      getMigrationsAhead({ postgres: undefined, dataMigrations: undefined }),
    ).toBe(null);
  });

  test("says how many, and which newer version ran here from when where it recorded it", () => {
    expect(
      getMigrationsAhead({
        postgres: {
          connected: true,
          [SCHEMA_MIGRATIONS_AHEAD_FIELD]: ["A1809300000000", "B1809400000000"],
        },
        dataMigrations: {
          connected: true,
          [DATA_MIGRATED_BY_FIELD]: {
            version: "14.0.110",
            at: "2026-12-02T09:30:00.000Z",
          },
        },
      }),
    ).toEqual({
      count: 2,
      migratedBy: { version: "14.0.110", at: "2026-12-02T09:30:00.000Z" },
    });

    expect(
      getMigrationsAhead({
        postgres: {
          connected: true,
          [SCHEMA_MIGRATIONS_AHEAD_FIELD]: ["A1809300000000"],
        },
        dataMigrations: {
          [DATA_MIGRATED_BY_FIELD]: { version: "14.0.110", at: "not a time" },
        },
      }),
    ).toEqual({ count: 1, migratedBy: null });
  });
});
