import ClickhouseSchemaSyncUtil, {
  ClickhouseSchemaIssue,
  ClickhouseSchemaIssueKind,
  ClickhouseSchemaSyncSnapshot,
  ClickhouseSchemaSyncStatus,
} from "../../../Types/Database/ClickhouseSchemaSync";
import MigrationRunUtil, {
  MigrationRunSnapshot,
  MigrationRunStatus,
} from "../../../Types/Database/MigrationRun";
import UpgradeHealthUtil, {
  InstallationHealthUpgrade,
  InstallationHealthUpgradeState,
  UpgradeMigrationFailure,
} from "../../../Types/InstallationHealth/UpgradeHealth";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE RUST SERVER'S MIGRATIONS ANSWER READS WHOLE ON THE PAGE (#14399).
 *
 * rust/crates/ou-admin/tests/fixtures/migrations_answer.json is an answer
 * of GET /api/admin/health/migrations with every block the Migrations page
 * shows, written by ou-admin's own test (migration_status.rs) from what it
 * answers with: a newer release's upgrade that failed, migrations pending
 * and ahead, the failed attempts of each runner, and a ClickHouse schema
 * sync that could not change a column. The page reads the latest run with
 * MigrationRunUtil.read, the sync with ClickhouseSchemaSyncUtil.read, and
 * each runner's block by its keys (MigrationStatus.tsx), which shows a
 * runner that is not connected as unreachable: here each is read back.
 */

const ANSWER_FILE: string = path.resolve(
  __dirname,
  "../../../../..",
  "rust/crates/ou-admin/tests/fixtures/migrations_answer.json",
);

type Runner = Record<string, unknown>;

type RawAnswer = {
  postgres: Runner;
  dataMigrations: Runner;
  upgrade: unknown;
  run: unknown;
  clickhouseSchema: unknown;
  startupMigrations: { recentFailures: Array<Record<string, unknown>> };
};

const readRaw: () => RawAnswer = (): RawAnswer => {
  return JSON.parse(fs.readFileSync(ANSWER_FILE, "utf8")) as RawAnswer;
};

const isTime: (value: unknown) => boolean = (value: unknown): boolean => {
  return typeof value === "string" && !Number.isNaN(Date.parse(value));
};

// A failed attempt as the page lists it: by name, with its error, host, release and time.
const expectFailureAsThePageReadsIt: (row: Record<string, unknown>) => void = (
  row: Record<string, unknown>,
): void => {
  expect(typeof row["migrationName"]).toBe("string");
  expect(typeof row["errorMessage"]).toBe("string");
  expect(isTime(row["attemptedAt"])).toBe(true);
  expect(typeof row["hostName"]).toBe("string");
  expect(typeof row["appVersion"]).toBe("string");
  expect(["string", "object"]).toContain(typeof row["errorStack"]);
};

// What the page reads of both runners' blocks.
const expectRunnerAsThePageReadsIt: (runner: Runner) => void = (
  runner: Runner,
): void => {
  expect(runner["connected"]).toBe(true);
  expect(typeof runner["isUpToDate"]).toBe("boolean");
  for (const count of ["totalPending", "totalApplied", "totalDefined"]) {
    expect(Number.isInteger(runner[count])).toBe(true);
  }
  const pending: unknown = runner["pendingMigrations"];
  expect(Array.isArray(pending)).toBe(true);
  expect((pending as Array<unknown>).length).toBe(runner["totalPending"]);
  for (const name of pending as Array<unknown>) {
    expect(typeof name).toBe("string");
  }
  expect(
    typeof (runner["latestDefinedMigration"] as Record<string, unknown>)[
      "name"
    ],
  ).toBe("string");
  const failures: unknown = runner["recentFailures"];
  expect(Array.isArray(failures)).toBe(true);
  expect((failures as Array<unknown>).length).toBeGreaterThan(0);
  for (const failure of failures as Array<Record<string, unknown>>) {
    expectFailureAsThePageReadsIt(failure);
    expect(typeof failure["isApplied"]).toBe("boolean");
  }
  expect(runner["lastFailedAt"]).toBe(
    (failures as Array<Record<string, unknown>>)[0]?.["attemptedAt"],
  );
  expect(runner["error"]).toBeUndefined();
};

describe("the Rust server's migrations answer", () => {
  test("the schema migrations' block reads, with the migrations a newer release applied", () => {
    const postgres: Runner = readRaw().postgres;

    expectRunnerAsThePageReadsIt(postgres);
    expect(postgres["isUpToDate"]).toBe(false);
    expect(
      (postgres["latestDefinedMigration"] as Record<string, unknown>)[
        "timestamp"
      ],
    ).toEqual(expect.any(Number));
    expect(
      typeof (postgres["latestAppliedMigration"] as Record<string, unknown>)[
        "name"
      ],
    ).toBe("string");
    expect(postgres["migrationsAhead"]).toEqual(["AddC1900000000000"]);
  });

  test("the data migrations' block reads, with the release that migrated the database", () => {
    const data: Runner = readRaw().dataMigrations;

    expectRunnerAsThePageReadsIt(data);
    expect(data["nextPendingMigration"]).toBe(
      (data["pendingMigrations"] as Array<string>)[0],
    );
    const lastExecuted: Record<string, unknown> = data[
      "lastExecutedMigration"
    ] as Record<string, unknown>;
    expect(typeof lastExecuted["name"]).toBe("string");
    expect(isTime(lastExecuted["executedAt"])).toBe(true);
    const migratedBy: Record<string, unknown> = data["migratedBy"] as Record<
      string,
      unknown
    >;
    expect(migratedBy["version"]).toBe("19.0.0");
    expect(isTime(migratedBy["at"])).toBe(true);
  });

  test("the latest run reads as the page's MigrationRunUtil reads it, whole", () => {
    const raw: RawAnswer = readRaw();
    const run: MigrationRunSnapshot | null = MigrationRunUtil.read(raw.run);

    expect(run).not.toBeNull();
    expect(run?.status).toBe(MigrationRunStatus.Failed);
    // Nothing the server answered is lost or changed in the reading.
    expect(run).toEqual(raw.run);
  });

  test("the ClickHouse schema sync reads as the page's ClickhouseSchemaSyncUtil reads it", () => {
    const raw: RawAnswer = readRaw();
    const sync: ClickhouseSchemaSyncSnapshot | null =
      ClickhouseSchemaSyncUtil.read(raw.clickhouseSchema);

    expect(sync).not.toBeNull();
    expect(sync?.status).toBe(ClickhouseSchemaSyncStatus.Failed);
    expect(
      sync?.issues.map((issue: ClickhouseSchemaIssue): string => {
        return issue.kind;
      }),
    ).toEqual([ClickhouseSchemaIssueKind.ColumnType]);
    expect(sync).toEqual(raw.clickhouseSchema);
  });

  test("the upgrade that stopped, and the failures it is read from, read as OneUptime Health reads them", () => {
    const raw: RawAnswer = readRaw();
    const upgrade: InstallationHealthUpgrade | null = UpgradeHealthUtil.read(
      raw.upgrade,
    );

    expect(upgrade).not.toBeNull();
    expect(upgrade?.state).toBe(InstallationHealthUpgradeState.Failed);
    expect(upgrade?.targetVersion).toBe("19.0.0");
    expect(upgrade).toEqual(raw.upgrade);

    const failures: Array<UpgradeMigrationFailure> =
      UpgradeHealthUtil.readFailures(raw.postgres["recentFailures"]);
    expect(failures.length).toBe(
      (raw.postgres["recentFailures"] as Array<unknown>).length,
    );
  });

  test("the startup migrations' failures read as the page lists them", () => {
    const failures: Array<Record<string, unknown>> =
      readRaw().startupMigrations.recentFailures;

    expect(failures.length).toBeGreaterThan(0);
    for (const failure of failures) {
      expectFailureAsThePageReadsIt(failure);
    }
  });
});
