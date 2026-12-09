import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { MigrationInterface, QueryRunner } from "typeorm";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { AddMonitorCronJobRunState1809348000010 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809348000010-AddMonitorCronJobRunState";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import TableColumnType from "../../../../Types/Database/TableColumnType";
import Permission from "../../../../Types/Permission";
import ModelImportExport from "../../../../Utils/ModelImportExport";

/*
 * The migration behind a Cron Job monitor's run state:
 * Monitor.cronJobRunState holds what the monitor knows about its job's
 * latest run - when it started and finished, how it ended, its exit code and
 * how long it took - built up from the job's pings at ingest and read by the
 * criteria and the every-minute sweep.
 *
 * The statements run against a fake QueryRunner, so up() and down() are told
 * apart. "Monitor" is written by every probe result, heartbeat and sweep, so
 * the column is nullable with no default and in no index: Postgres adds it
 * without rewriting or scanning the table. The migration has to be
 * registered, named for its class and ordered after every migration before
 * it, or it never runs; the schema drift check holds its statement to the
 * model.
 */

const MIGRATION_TIMESTAMP: string = "1809348000010";
const MIGRATION_BASE_NAME: string = "AddMonitorCronJobRunState";
const MIGRATION_CLASS_NAME: string = `${MIGRATION_BASE_NAME}${MIGRATION_TIMESTAMP}`;
const PREVIOUS_MIGRATION: string =
  "AddShowRelatedIncidentsOnEpisodesToStatusPage1809348000000";

const MIGRATION_DIRECTORY: string = path.join(
  __dirname,
  "../../../../Server/Infrastructure/Postgres/SchemaMigrations",
);

async function statementsOf(direction: "up" | "down"): Promise<Array<string>> {
  const statements: Array<string> = [];
  const runner: QueryRunner = {
    query: async (sql: string): Promise<void> => {
      statements.push(sql);
    },
  } as unknown as QueryRunner;
  const migration: MigrationInterface =
    new AddMonitorCronJobRunState1809348000010();

  if (direction === "up") {
    await migration.up(runner);
  } else {
    await migration.down(runner);
  }

  return statements;
}

describe("AddMonitorCronJobRunState1809348000010", () => {
  test("adds cronJobRunState to Monitor, a nullable jsonb with no default", async () => {
    expect(await statementsOf("up")).toEqual([
      `ALTER TABLE "Monitor" ADD "cronJobRunState" jsonb`,
    ]);
  });

  test("builds no index, adds no key, backfills nothing and touches no other table", async () => {
    for (const statement of await statementsOf("up")) {
      expect(statement).not.toMatch(
        /CREATE (UNIQUE )?INDEX|FOREIGN KEY|DEFAULT|NOT NULL|UPDATE /i,
      );
      expect(statement).toMatch(/^ALTER TABLE "Monitor" /);
    }
  });

  test("down drops the column up added, and nothing else", async () => {
    expect(await statementsOf("down")).toEqual([
      `ALTER TABLE "Monitor" DROP COLUMN "cronJobRunState"`,
    ]);
  });

  test("the model declares the column it adds: JSON, not required, written by OneUptime only and read by everyone who reads a monitor", () => {
    const model: Monitor = new Monitor();

    expect(model.getTableColumns().columns).toContain("cronJobRunState");
    expect(model.getTableColumnMetadata("cronJobRunState").type).toBe(
      TableColumnType.JSON,
    );
    expect(
      model.getTableColumnMetadata("cronJobRunState").required,
    ).toBeFalsy();
    expect(model.getColumnAccessControlFor("cronJobRunState")?.create).toEqual(
      [],
    );
    expect(model.getColumnAccessControlFor("cronJobRunState")?.update).toEqual(
      [],
    );
    // The same readers as the monitor's status: a Viewer's page must load.
    expect(model.getColumnAccessControlFor("cronJobRunState")?.read).toEqual(
      model.getColumnAccessControlFor("currentMonitorStatusId")?.read,
    );
    expect(model.getColumnAccessControlFor("cronJobRunState")?.read).toEqual(
      expect.arrayContaining([
        Permission.Viewer,
        Permission.MonitorViewer,
        Permission.ReadProjectMonitor,
      ]),
    );
  });

  test("is never exported or imported: a copy of a monitor has not heard from its job", () => {
    expect(
      ModelImportExport.getImportExportableColumnNames(Monitor),
    ).not.toContain("cronJobRunState");
  });

  test("is registered once, under its own name, after every migration before it", () => {
    const names: Array<string> = SchemaMigrations.map(
      (migration: { name: string }): string => {
        return migration.name;
      },
    );

    expect(
      names.filter((name: string): boolean => {
        return name === MIGRATION_CLASS_NAME;
      }),
    ).toHaveLength(1);
    expect(new AddMonitorCronJobRunState1809348000010().name).toBe(
      MIGRATION_CLASS_NAME,
    );

    const timestamps: Array<number> = fs
      .readdirSync(MIGRATION_DIRECTORY)
      .map((file: string): number => {
        return Number(file.split("-")[0]);
      })
      .filter((value: number): boolean => {
        return Number.isFinite(value) && value > 0;
      });

    // After every migration whose file was there before it.
    expect(Number(MIGRATION_TIMESTAMP)).toBeGreaterThan(
      Math.max(
        ...timestamps.filter((value: number): boolean => {
          return value < Number(MIGRATION_TIMESTAMP);
        }),
      ),
    );
    expect(names.indexOf(PREVIOUS_MIGRATION)).toBeGreaterThan(-1);
    expect(names.indexOf(MIGRATION_CLASS_NAME)).toBeGreaterThan(
      names.indexOf(PREVIOUS_MIGRATION),
    );
    expect(
      fs.existsSync(
        path.join(
          MIGRATION_DIRECTORY,
          `${MIGRATION_TIMESTAMP}-${MIGRATION_BASE_NAME}.ts`,
        ),
      ),
    ).toBe(true);
  });
});
