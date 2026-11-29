import { describe, expect, test } from "@jest/globals";
import { QueryRunner, getMetadataArgsStorage } from "typeorm";
import { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { AddIncomingCallPolicyGreetingLanguage1809188121549 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188121549-AddIncomingCallPolicyGreetingLanguage";
import IncomingCallPolicy from "../../../../Models/DatabaseModels/IncomingCallPolicy";
import ColumnLength from "../../../../Types/Database/ColumnLength";
import ColumnType from "../../../../Types/Database/ColumnType";

/*
 * AddIncomingCallPolicyGreetingLanguage (#11549): the language an incoming
 * call policy's greetings are written in, which a call speaks them in. A
 * nullable column with no default: Postgres adds it without rewriting a
 * row, and nothing is backfilled - empty is English, so every policy there
 * is sounds exactly as it did until its team says otherwise.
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

describe("AddIncomingCallPolicyGreetingLanguage1809188121549", () => {
  test("adds the one column to IncomingCallPolicy, and nothing else", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddIncomingCallPolicyGreetingLanguage1809188121549().up(
          runner,
        );
      }),
    ).toEqual([
      `ALTER TABLE "IncomingCallPolicy" ADD "greetingLanguage" character varying(100)`,
    ]);
  });

  test("nullable, no default, no index, no key, no row rewritten", async () => {
    for (const statement of await statementsOf((runner: QueryRunner) => {
      return new AddIncomingCallPolicyGreetingLanguage1809188121549().up(
        runner,
      );
    })) {
      expect(statement).not.toMatch(
        /NOT NULL|DEFAULT|CREATE (UNIQUE )?INDEX|FOREIGN KEY|UPDATE /i,
      );
    }
  });

  test("the statement is the model's: a short text TypeORM maps as a nullable varchar(100), so the drift check finds nothing", () => {
    const column: ColumnMetadataArgs | undefined = getMetadataArgsStorage()
      .filterColumns(IncomingCallPolicy)
      .find((candidate: ColumnMetadataArgs): boolean => {
        return candidate.propertyName === "greetingLanguage";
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
        return new AddIncomingCallPolicyGreetingLanguage1809188121549().down(
          runner,
        );
      }),
    ).toEqual([
      `ALTER TABLE "IncomingCallPolicy" DROP COLUMN "greetingLanguage"`,
    ]);
  });

  test("registered once, numbered after every migration before it", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === AddIncomingCallPolicyGreetingLanguage1809188121549;
      }),
    ).toHaveLength(1);

    const position: number = registered.indexOf(
      AddIncomingCallPolicyGreetingLanguage1809188121549,
    );

    expect(
      Math.max(...registered.slice(0, position).map(timestampOf)),
    ).toBeLessThan(
      timestampOf(AddIncomingCallPolicyGreetingLanguage1809188121549),
    );
    expect(new AddIncomingCallPolicyGreetingLanguage1809188121549().name).toBe(
      "AddIncomingCallPolicyGreetingLanguage1809188121549",
    );
  });
});
