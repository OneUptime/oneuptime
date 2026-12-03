import CloudResource from "../../../../Models/DatabaseModels/CloudResource";
import OnlineDdl, {
  OnlineIndex,
} from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { AddCloudResourceLowerIdentifierAndNameIndexes1809188740000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188740000-AddCloudResourceLowerIdentifierAndNameIndexes";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import QueryHelper from "../../../../Server/Types/Database/QueryHelper";
import { QueryRunner, getMetadataArgsStorage } from "typeorm";
import type { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * THE INDEXES A CLOUD RESOURCE IS FOUND BY ITS IDENTIFIER, AND A NEW ONE'S
 * NAME CHECKED, WITH (#12490).
 *
 * CloudResourceService finds a resource by its identifier, and checks a new
 * one's name, whatever their case: "projectId" = $1 AND LOWER(<column>) = $2
 * AND "deletedAt" IS NULL. Until these indexes, nothing indexed LOWER(...),
 * and each lookup read every resource of the project. Here: the migration's
 * statements against a fake QueryRunner (OnlineDdl's own steps recorded as
 * "online: ..."), its place in Index.ts, the model declaring both indexes by
 * name so no generated migration ever drops them, and the lookups comparing
 * the very expressions the indexes are built on. The planner's use of them,
 * on 50,000 resources, is shown on a real Postgres
 * (CloudResourceLookupPostgres).
 */

const IDENTIFIER_INDEX: string =
  "IDX_CLOUD_RESOURCE_PROJECT_LOWER_RESOURCE_IDENTIFIER";
const NAME_INDEX: string = "IDX_CLOUD_RESOURCE_PROJECT_LOWER_NAME";
const CREATE_IDENTIFIER_INDEX: string = `CREATE INDEX "${IDENTIFIER_INDEX}" ON "CloudResource" ("projectId", LOWER("resourceIdentifier")) WHERE "deletedAt" IS NULL`;
const CREATE_NAME_INDEX: string = `CREATE INDEX "${NAME_INDEX}" ON "CloudResource" ("projectId", LOWER("name")) WHERE "deletedAt" IS NULL`;

async function statementsOf(
  run: (runner: QueryRunner) => Promise<void>,
): Promise<Array<string>> {
  const statements: Array<string> = [];

  for (const step of ["createIndex", "dropIndex"] as const) {
    jest.spyOn(OnlineDdl, step).mockImplementation((async (
      _runner: QueryRunner,
      statement: string,
    ) => {
      statements.push(`online: ${statement}`);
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

describe("AddCloudResourceLowerIdentifierAndNameIndexes1809188740000", () => {
  test("builds both indexes online, outside a transaction - and nothing else", async () => {
    const migration: AddCloudResourceLowerIdentifierAndNameIndexes1809188740000 =
      new AddCloudResourceLowerIdentifierAndNameIndexes1809188740000();

    expect(migration.transaction).toBe(false);
    expect(
      await statementsOf((runner: QueryRunner) => {
        return migration.up(runner);
      }),
    ).toEqual([
      `online: ${CREATE_IDENTIFIER_INDEX}`,
      `online: ${CREATE_NAME_INDEX}`,
    ]);
  });

  test.each([
    [IDENTIFIER_INDEX, CREATE_IDENTIFIER_INDEX, `LOWER("resourceIdentifier")`],
    [NAME_INDEX, CREATE_NAME_INDEX, `LOWER("name")`],
  ])(
    "OnlineDdl reads %s as a build it can run concurrently, its expression and predicate kept",
    (name: string, statement: string, expression: string) => {
      const parsed: OnlineIndex = OnlineDdl.parseCreateIndex(statement);

      expect(parsed.name).toBe(name);
      expect(parsed.quotedTable).toBe(`"CloudResource"`);
      expect(parsed.build).toContain("CREATE INDEX CONCURRENTLY IF NOT EXISTS");
      expect(parsed.build).toContain(`("projectId", ${expression})`);
      expect(parsed.build).toMatch(/WHERE "deletedAt" IS NULL$/);
    },
  );

  test("neither index is unique: a pair of values that differ only in case, which the index on the value as written lets stand, cannot fail it", () => {
    for (const statement of [CREATE_IDENTIFIER_INDEX, CREATE_NAME_INDEX]) {
      expect(statement).not.toMatch(/UNIQUE/i);
    }
  });

  test("down() takes both away, online", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddCloudResourceLowerIdentifierAndNameIndexes1809188740000().down(
          runner,
        );
      }),
    ).toEqual([
      `online: DROP INDEX "public"."${NAME_INDEX}"`,
      `online: DROP INDEX "public"."${IDENTIFIER_INDEX}"`,
    ]);
  });

  test("is registered once, numbered after every migration before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    // A migration's number, from its name; the first ones carry none.
    const trailingTimestamp: RegExp = /(\d{13})$/;
    const timestampOf: (migration: unknown) => number = (
      migration: unknown,
    ): number => {
      return Number(
        trailingTimestamp.exec((migration as { name: string }).name)?.[1] || 0,
      );
    };

    expect(
      registered.filter((candidate: unknown): boolean => {
        return (
          candidate ===
          AddCloudResourceLowerIdentifierAndNameIndexes1809188740000
        );
      }),
    ).toHaveLength(1);

    const position: number = registered.indexOf(
      AddCloudResourceLowerIdentifierAndNameIndexes1809188740000,
    );

    expect(
      Math.max(...registered.slice(0, position).map(timestampOf)),
    ).toBeLessThan(
      timestampOf(AddCloudResourceLowerIdentifierAndNameIndexes1809188740000),
    );
    expect(
      new AddCloudResourceLowerIdentifierAndNameIndexes1809188740000().name,
    ).toBe("AddCloudResourceLowerIdentifierAndNameIndexes1809188740000");
  });
});

describe("the model and the lookups say the same", () => {
  test.each([
    [IDENTIFIER_INDEX, ["projectId", "resourceIdentifier"]],
    [NAME_INDEX, ["projectId", "name"]],
  ])(
    "CloudResource declares %s by name with synchronize: false, so no generated migration drops it",
    (name: string, columns: Array<string>) => {
      const declared: Array<IndexMetadataArgs> =
        getMetadataArgsStorage().indices.filter((index: IndexMetadataArgs) => {
          return index.target === CloudResource && index.name === name;
        });

      expect(declared).toHaveLength(1);
      expect(declared[0]!.synchronize).toBe(false);
      expect(declared[0]!.columns).toEqual(columns);
    },
  );

  test("the unique index on the identifier as written stays: the guard against two rows of one identifier", () => {
    const unique: Array<IndexMetadataArgs> =
      getMetadataArgsStorage().indices.filter((index: IndexMetadataArgs) => {
        return (
          index.target === CloudResource &&
          index.unique === true &&
          JSON.stringify(index.columns) ===
            JSON.stringify(["projectId", "resourceIdentifier"])
        );
      });

    expect(unique).toHaveLength(1);
  });

  test.each([
    ["resourceIdentifier", "Azure_Container_Apps|SUB-1|EastUS"],
    ["name", "Orders Queue"],
  ])(
    "a lookup by %s compares LOWER(<the column>) with the value in lower case: the expression its index is built on",
    (column: string, value: string) => {
      const operator: {
        getSql: (alias: string) => string;
        objectLiteralParameters: Record<string, unknown>;
      } = QueryHelper.findWithSameText(value) as unknown as {
        getSql: (alias: string) => string;
        objectLiteralParameters: Record<string, unknown>;
      };

      expect(operator.getSql(`"CloudResource"."${column}"`)).toMatch(
        new RegExp(
          `^\\(LOWER\\("CloudResource"\\."${column}"\\) = :[A-Za-z0-9_]+\\)$`,
        ),
      );
      expect(Object.values(operator.objectLiteralParameters)).toEqual([
        value.toLowerCase(),
      ]);
    },
  );
});
