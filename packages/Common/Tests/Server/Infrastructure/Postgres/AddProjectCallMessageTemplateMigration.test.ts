import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { QueryRunner, getMetadataArgsStorage } from "typeorm";
import { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { AddProjectCallMessageTemplate1809188600000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188600000-AddProjectCallMessageTemplate";
import Project from "../../../../Models/DatabaseModels/Project";
import ColumnLength from "../../../../Types/Database/ColumnLength";
import ColumnType from "../../../../Types/Database/ColumnType";
import { CALL_MESSAGE_TEMPLATE_MAX_LENGTH } from "../../../../Utils/Call/OnCallPageCallMessage";

/*
 * AddProjectCallMessageTemplate (#12547): the project's own call message,
 * said by every on-call page's call where it said the title. A nullable
 * column with no default: Postgres adds it without rewriting a row, and
 * nothing is backfilled - no project has a message, so every call says its
 * title exactly as it did.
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

// The column as TypeORM maps it: what the generator compares the database with.
function typeOrmColumn(propertyName: string): ColumnMetadataArgs {
  const column: ColumnMetadataArgs | undefined = getMetadataArgsStorage()
    .filterColumns(Project)
    .find((candidate: ColumnMetadataArgs): boolean => {
      return candidate.propertyName === propertyName;
    });

  expect(column).toBeDefined();

  return column!;
}

describe("AddProjectCallMessageTemplate1809188600000", () => {
  test("adds the project's call message, and nothing else", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddProjectCallMessageTemplate1809188600000().up(runner);
      }),
    ).toEqual([
      `ALTER TABLE "Project" ADD "callMessageTemplate" character varying(500)`,
    ]);
  });

  test("no NOT NULL, no default, no index, no key, no row rewritten", async () => {
    const statements: Array<string> = await statementsOf(
      (runner: QueryRunner) => {
        return new AddProjectCallMessageTemplate1809188600000().up(runner);
      },
    );

    for (const statement of statements) {
      expect(statement).not.toMatch(
        /NOT NULL|DEFAULT|CREATE (UNIQUE )?INDEX|FOREIGN KEY|UPDATE |now\(\)/i,
      );
    }
  });

  test("the column is the model's: a long text TypeORM maps as a nullable varchar(500), so the drift check finds nothing", () => {
    const column: ColumnMetadataArgs = typeOrmColumn("callMessageTemplate");

    expect(column.options.type).toBe(ColumnType.LongText);
    expect(column.options.length).toBe(ColumnLength.LongText);
    expect(String(ColumnLength.LongText)).toBe("500");
    expect(column.options.nullable).toBe(true);
    expect(column.options.default).toBeUndefined();
  });

  test("holds the longest message a project can keep", () => {
    expect(Number(ColumnLength.LongText)).toBe(
      CALL_MESSAGE_TEMPLATE_MAX_LENGTH,
    );
  });

  test("down drops what up added", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddProjectCallMessageTemplate1809188600000().down(runner);
      }),
    ).toEqual([`ALTER TABLE "Project" DROP COLUMN "callMessageTemplate"`]);
  });

  test("registered once, numbered after every migration before it", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === AddProjectCallMessageTemplate1809188600000;
      }),
    ).toHaveLength(1);

    const position: number = registered.indexOf(
      AddProjectCallMessageTemplate1809188600000,
    );

    expect(
      Math.max(...registered.slice(0, position).map(timestampOf)),
    ).toBeLessThan(timestampOf(AddProjectCallMessageTemplate1809188600000));
    expect(new AddProjectCallMessageTemplate1809188600000().name).toBe(
      "AddProjectCallMessageTemplate1809188600000",
    );
  });

  /*
   * The only migration file of its number: another branch's migration
   * merged in under the same number would run in an order nobody chose.
   * Its number was taken twice before it landed.
   */
  test("the only migration file of its number", () => {
    const files: Array<string> = fs.readdirSync(
      path.join(
        __dirname,
        "../../../../Server/Infrastructure/Postgres/SchemaMigrations",
      ),
    );

    expect(
      files.filter((file: string): boolean => {
        return file.startsWith(
          `${timestampOf(AddProjectCallMessageTemplate1809188600000)}-`,
        );
      }),
    ).toEqual(["1809188600000-AddProjectCallMessageTemplate.ts"]);
  });
});
