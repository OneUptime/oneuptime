import TelemetryException from "../../../../Models/DatabaseModels/TelemetryException";
import User from "../../../../Models/DatabaseModels/User";
import OnlineDdl, {
  OnlineIndex,
} from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { DropWhoDidItKeysToUser1809189200000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189200000-DropWhoDidItKeysToUser";
import { KeepExceptionsOfADeletedAssignee1809189210000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189210000-KeepExceptionsOfADeletedAssignee";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import {
  DefaultNamingStrategy,
  QueryRunner,
  getMetadataArgsStorage,
} from "typeorm";
import type { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import type { RelationMetadataArgs } from "typeorm/metadata-args/RelationMetadataArgs";

/*
 * DELETING AN ACCOUNT LEAVES THE EXCEPTIONS ASSIGNED TO IT, ASSIGNED TO NO
 * ONE (#12212).
 *
 * TelemetryException.assignToUserId's key to "User" was ON DELETE CASCADE:
 * deleting the account of someone who had left a project deleted every
 * exception still assigned to them there, with its activity and former
 * fingerprints. Now it clears the column, as unassigning does, and the
 * column has the index the key's statement reads, so the account's delete
 * no longer reads every exception to find them.
 *
 * Pure SQL-contract assertions against a fake QueryRunner; OnlineDdl's steps
 * are recorded as "<step>: <statement>". KeysToUserPostgres.test.ts runs it
 * on Postgres.
 */

const NAMING: DefaultNamingStrategy = new DefaultNamingStrategy();

const INDEX_NAME: string = "IDX_9e063cb026d0fa4d791ab5e160";
const KEY_NAME: string = "FK_f7ec3f51dae2b4963cfb8fe5c46";
const WHERE: string = '"assignToUserId" IS NOT NULL';

const CREATE_INDEX: string = `CREATE INDEX "${INDEX_NAME}" ON "TelemetryException" ("assignToUserId") WHERE ${WHERE}`;
const ADD_KEY: string = `ALTER TABLE "TelemetryException" ADD CONSTRAINT "${KEY_NAME}" FOREIGN KEY ("assignToUserId") REFERENCES "User"("_id") ON DELETE SET NULL ON UPDATE NO ACTION`;

async function statementsOf(
  run: (runner: QueryRunner) => Promise<void>,
): Promise<Array<string>> {
  const statements: Array<string> = [];

  for (const step of [
    "createIndex",
    "dropIndex",
    "addForeignKey",
    "replaceForeignKey",
  ] as const) {
    jest.spyOn(OnlineDdl, step).mockImplementation((async (
      _runner: QueryRunner,
      statement: string,
    ) => {
      statements.push(`${step}: ${statement}`);
    }) as never);
  }

  await run({
    isTransactionActive: false,
    query: (sql: string): Promise<undefined> => {
      statements.push(sql);
      return Promise.resolve(undefined);
    },
  } as unknown as QueryRunner);

  return statements;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("KeepExceptionsOfADeletedAssignee1809189210000", () => {
  test("names the index and the key as TypeORM names them from the model: the drift check finds nothing", () => {
    expect(
      NAMING.indexName("TelemetryException", ["assignToUserId"], WHERE),
    ).toBe(INDEX_NAME);
    expect(
      NAMING.foreignKeyName("TelemetryException", ["assignToUserId"]),
    ).toBe(KEY_NAME);
  });

  test("builds the index online first, then swaps the key in one statement and validates it - and nothing else", async () => {
    const migration: KeepExceptionsOfADeletedAssignee1809189210000 =
      new KeepExceptionsOfADeletedAssignee1809189210000();

    expect(migration.transaction).toBe(false);

    expect(
      await statementsOf((runner: QueryRunner) => {
        return migration.up(runner);
      }),
    ).toEqual([
      `createIndex: ${CREATE_INDEX}`,
      `replaceForeignKey: ${ADD_KEY}`,
    ]);
  });

  test("OnlineDdl reads the build as a concurrent one on the exceptions, partial on the assignee", () => {
    const parsed: OnlineIndex = OnlineDdl.parseCreateIndex(CREATE_INDEX);

    expect(parsed.name).toBe(INDEX_NAME);
    expect(parsed.quotedTable).toBe('"TelemetryException"');
    expect(parsed.build).toBe(
      `CREATE INDEX CONCURRENTLY IF NOT EXISTS "${INDEX_NAME}" ON "TelemetryException" ("assignToUserId") WHERE ${WHERE}`,
    );
  });

  test('and the key as one to "User" that sets the column to null - swapped in one statement, never a moment without it', () => {
    const parsed: ReturnType<typeof OnlineDdl.parseAddForeignKey> =
      OnlineDdl.parseAddForeignKey(ADD_KEY);

    expect(parsed.name).toBe(KEY_NAME);
    expect(parsed.quotedTable).toBe('"TelemetryException"');
    expect(parsed.quotedReferencedTable).toBe('"User"');
    // As pg_constraint spells them: SET NULL, NO ACTION.
    expect(parsed.onDelete).toBe("n");
    expect(parsed.onUpdate).toBe("a");
    expect(parsed.replaceNotValid).toBe(
      `ALTER TABLE "TelemetryException" DROP CONSTRAINT IF EXISTS "${KEY_NAME}", ADD CONSTRAINT "${KEY_NAME}" FOREIGN KEY ("assignToUserId") REFERENCES "User"("_id") ON DELETE SET NULL ON UPDATE NO ACTION NOT VALID`,
    );
  });

  test("down() puts the key back as it was, then drops the index, as generated", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new KeepExceptionsOfADeletedAssignee1809189210000().down(runner);
      }),
    ).toEqual([
      `ALTER TABLE "TelemetryException" DROP CONSTRAINT "${KEY_NAME}"`,
      `ALTER TABLE "TelemetryException" ADD CONSTRAINT "${KEY_NAME}" FOREIGN KEY ("assignToUserId") REFERENCES "User"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
      `DROP INDEX "public"."${INDEX_NAME}"`,
    ]);
  });

  test("is registered once, after the keys of who did something are dropped, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const position: number = registered.indexOf(
      KeepExceptionsOfADeletedAssignee1809189210000,
    );

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === KeepExceptionsOfADeletedAssignee1809189210000;
      }),
    ).toHaveLength(1);
    expect(position).toBeGreaterThan(
      registered.indexOf(DropWhoDidItKeysToUser1809189200000),
    );
    expect(new KeepExceptionsOfADeletedAssignee1809189210000().name).toBe(
      "KeepExceptionsOfADeletedAssignee1809189210000",
    );

    const TIMESTAMP: RegExp = /(\d{13})$/;
    const own: number = Number(
      TIMESTAMP.exec(
        new KeepExceptionsOfADeletedAssignee1809189210000().name,
      )![1],
    );

    for (const earlier of registered.slice(0, position)) {
      const timestamp: string | undefined = TIMESTAMP.exec(
        (earlier as { name: string }).name,
      )?.[1];

      if (timestamp) {
        expect(Number(timestamp)).toBeLessThan(own);
      }
    }
  });
});

describe("the model declares what the migration makes", () => {
  test("the assignee's relation sets the column to null when the person goes", () => {
    const relation: RelationMetadataArgs | undefined =
      getMetadataArgsStorage().relations.find(
        (candidate: RelationMetadataArgs): boolean => {
          return (
            candidate.target === TelemetryException &&
            candidate.propertyName === "assignToUser"
          );
        },
      );

    expect(relation).toBeDefined();
    expect((relation!.type as () => unknown)()).toBe(User);
    expect(relation!.options.onDelete).toBe("SET NULL");
    expect(relation!.options.createForeignKeyConstraints).not.toBe(false);
  });

  test("and the column its index, once, partial on the exceptions assigned to someone", () => {
    const declared: Array<IndexMetadataArgs> =
      getMetadataArgsStorage().indices.filter(
        (index: IndexMetadataArgs): boolean => {
          return (
            index.target === TelemetryException &&
            Array.isArray(index.columns) &&
            (index.columns as Array<string>)[0] === "assignToUserId"
          );
        },
      );

    expect(
      declared.map((index: IndexMetadataArgs) => {
        return {
          columns: index.columns,
          unique: Boolean(index.unique),
          where: index.where,
        };
      }),
    ).toEqual([{ columns: ["assignToUserId"], unique: false, where: WHERE }]);
  });
});
