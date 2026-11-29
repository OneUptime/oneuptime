import { describe, expect, test } from "@jest/globals";
import { QueryRunner, getMetadataArgsStorage } from "typeorm";
import { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { AddUserClockFormat1809188021304 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188021304-AddUserClockFormat";
import User from "../../../../Models/DatabaseModels/User";
import ColumnLength from "../../../../Types/Database/ColumnLength";
import ColumnType from "../../../../Types/Database/ColumnType";

/*
 * AddUserClockFormat (#10304): the 12- or 24-hour clock a person chose in
 * User Settings, beside their time zone and language. A nullable column with
 * no default: Postgres adds it without rewriting a row, and nothing is
 * backfilled - empty is Automatic, so every time reads exactly as it did
 * until a person chooses a clock.
 */

const MIGRATION_TIMESTAMP: RegExp = /(\d{13})$/;

async function statementsOf(
  run: (runner: QueryRunner) => Promise<void>,
): Promise<Array<string>> {
  const statements: Array<string> = [];

  await run({
    isTransactionActive: false,
    query: (sql: string): Promise<undefined> => {
      statements.push(sql);
      return Promise.resolve(undefined);
    },
  } as unknown as QueryRunner);

  return statements;
}

function timestampOf(migration: unknown): number {
  return Number(
    MIGRATION_TIMESTAMP.exec((migration as { name: string }).name)?.[1] || 0,
  );
}

describe("AddUserClockFormat1809188021304", () => {
  test("adds the one column to User, and nothing else", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddUserClockFormat1809188021304().up(runner);
      }),
    ).toEqual([`ALTER TABLE "User" ADD "clockFormat" character varying(100)`]);
  });

  test("nullable, no default, no index, no key, no row rewritten", async () => {
    for (const statement of await statementsOf((runner: QueryRunner) => {
      return new AddUserClockFormat1809188021304().up(runner);
    })) {
      expect(statement).not.toMatch(
        /NOT NULL|DEFAULT|CREATE (UNIQUE )?INDEX|FOREIGN KEY|UPDATE /i,
      );
    }
  });

  test("the statement is the model's: a short text TypeORM maps as a nullable varchar(100), so the drift check finds nothing", () => {
    const column: ColumnMetadataArgs | undefined = getMetadataArgsStorage()
      .filterColumns(User)
      .find((candidate: ColumnMetadataArgs): boolean => {
        return candidate.propertyName === "clockFormat";
      });

    expect(column).toBeDefined();
    expect(column!.options.type).toBe(ColumnType.ShortText);
    expect(column!.options.length).toBe(ColumnLength.ShortText);
    expect(String(ColumnLength.ShortText)).toBe("100");
    expect(column!.options.nullable).toBe(true);
    expect(column!.options.default).toBeUndefined();
  });

  test("down drops what up added", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddUserClockFormat1809188021304().down(runner);
      }),
    ).toEqual([`ALTER TABLE "User" DROP COLUMN "clockFormat"`]);
  });

  test("registered once, numbered after every migration before it", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === AddUserClockFormat1809188021304;
      }),
    ).toHaveLength(1);

    const position: number = registered.indexOf(
      AddUserClockFormat1809188021304,
    );

    expect(
      Math.max(...registered.slice(0, position).map(timestampOf)),
    ).toBeLessThan(timestampOf(AddUserClockFormat1809188021304));
    expect(new AddUserClockFormat1809188021304().name).toBe(
      "AddUserClockFormat1809188021304",
    );
  });
});
