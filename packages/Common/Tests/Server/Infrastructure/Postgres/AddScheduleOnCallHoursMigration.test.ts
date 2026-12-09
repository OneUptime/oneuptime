import { AddScheduleOnCallHours1809189520000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189520000-AddScheduleOnCallHours";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import OnCallDutyPolicySchedule from "../../../../Models/DatabaseModels/OnCallDutyPolicySchedule";
import TableColumnType from "../../../../Types/Database/TableColumnType";
import { QueryRunner } from "typeorm";
import { describe, expect, test } from "@jest/globals";

/*
 * WHETHER A SCHEDULE COVERS ONLY ITS LAYERS' ACTIVE HOURS (#12654):
 * OnCallDutyPolicySchedule.coversOnlyActiveHours, off for every schedule
 * there is, and rosterOffHoursUntil, written with the roster.
 *
 * Neither column rewrites the table: a boolean with a constant default is
 * kept once in the catalogue, and the date is nullable with no default.
 * Pure SQL-contract assertions against a fake QueryRunner; the schema drift
 * check holds the statements to the model.
 */

const TABLE: string = "OnCallDutyPolicySchedule";

// The 13-digit timestamp a migration class is named with.
const MIGRATION_TIMESTAMP: RegExp = /(\d{13})$/;

async function statementsOf(
  run: (runner: QueryRunner) => Promise<void>,
): Promise<Array<string>> {
  const statements: Array<string> = [];

  await run({
    isTransactionActive: true,
    query: (sql: string): Promise<undefined> => {
      statements.push(sql);
      return Promise.resolve(undefined);
    },
  } as unknown as QueryRunner);

  return statements;
}

describe("AddScheduleOnCallHours1809189520000", () => {
  test("adds the setting, off for every schedule, and the roster's off hours, in a transaction", async () => {
    const migration: AddScheduleOnCallHours1809189520000 =
      new AddScheduleOnCallHours1809189520000();

    expect(
      (migration as unknown as { transaction?: boolean }).transaction,
    ).toBeUndefined();
    expect(
      await statementsOf((runner: QueryRunner) => {
        return migration.up(runner);
      }),
    ).toEqual([
      `ALTER TABLE "${TABLE}" ADD "coversOnlyActiveHours" boolean NOT NULL DEFAULT false`,
      `ALTER TABLE "${TABLE}" ADD "rosterOffHoursUntil" TIMESTAMP WITH TIME ZONE`,
    ]);
  });

  test("down() drops both columns, the last added first", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddScheduleOnCallHours1809189520000().down(runner);
      }),
    ).toEqual([
      `ALTER TABLE "${TABLE}" DROP COLUMN "rosterOffHoursUntil"`,
      `ALTER TABLE "${TABLE}" DROP COLUMN "coversOnlyActiveHours"`,
    ]);
  });

  test("the columns are the model's: the setting a boolean that defaults to off, the roster's a date", () => {
    const schedule: OnCallDutyPolicySchedule = new OnCallDutyPolicySchedule();

    expect(schedule.getTableColumnMetadata("coversOnlyActiveHours")).toEqual(
      expect.objectContaining({
        type: TableColumnType.Boolean,
        required: true,
        isDefaultValueColumn: true,
        defaultValue: false,
      }),
    );
    expect(schedule.getTableColumnMetadata("rosterOffHoursUntil")).toEqual(
      expect.objectContaining({ type: TableColumnType.Date }),
    );
  });

  test("is registered once, after every migration before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const position: number = registered.indexOf(
      AddScheduleOnCallHours1809189520000,
    );

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === AddScheduleOnCallHours1809189520000;
      }),
    ).toHaveLength(1);

    const timestamps: Array<number> = registered.map((migration: unknown) => {
      return Number(
        MIGRATION_TIMESTAMP.exec((migration as { name: string }).name)?.[1] ||
          0,
      );
    });

    expect(Math.max(...timestamps.slice(0, position))).toBeLessThan(
      1809189520000,
    );
    expect(new AddScheduleOnCallHours1809189520000().name).toBe(
      "AddScheduleOnCallHours1809189520000",
    );
  });
});
