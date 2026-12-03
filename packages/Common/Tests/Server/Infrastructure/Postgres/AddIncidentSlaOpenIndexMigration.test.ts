import IncidentSla from "../../../../Models/DatabaseModels/IncidentSla";
import OnlineDdl, {
  OnlineIndex,
} from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { AddIncidentSlaOpenIndex1809188530000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188530000-AddIncidentSlaOpenIndex";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import {
  DefaultNamingStrategy,
  QueryRunner,
  getMetadataArgsStorage,
} from "typeorm";
import type { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * THE INDEX OF THE OPEN SLAs (#12331).
 *
 * Every minute IncidentSla:CheckSlaBreaches and both reads of
 * IncidentSla:SendNoteReminders page through the open SLAs for the ones
 * with something due: `"resolvedAt" IS NULL AND "deletedAt" IS NULL AND
 * <due> AND _id > $cursor ORDER BY _id LIMIT 500` (IncidentSlaDue). The
 * reminder reads used to scan every SLA ever written to find the open
 * ones; this index holds the open ones only, in _id order.
 *
 * Named as TypeORM names it from the model's declaration, so the schema
 * drift check finds nothing to change, and built online, outside a
 * transaction (OnlineDdl): IncidentSla already holds data. Pure
 * SQL-contract assertions against a fake QueryRunner; OnlineDdl's own steps
 * are recorded as "online: <statement>". That Postgres builds the very
 * index the model declares, and reads the open SLAs from it, is shown on
 * Postgres (IncidentSlaDuePostgres.test.ts).
 */

const NAME: string = "IDX_dfca55f7f9bd562088866fe209";
const WHERE: string = `"resolvedAt" IS NULL AND "deletedAt" IS NULL`;
const CREATE: string = `CREATE INDEX "${NAME}" ON "IncidentSla" ("_id") WHERE ${WHERE}`;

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

describe("AddIncidentSlaOpenIndex1809188530000", () => {
  test("the index is named as TypeORM names it: the drift check finds nothing", () => {
    expect(
      new DefaultNamingStrategy().indexName("IncidentSla", ["_id"], WHERE),
    ).toBe(NAME);
  });

  test("builds it online, outside a transaction - and nothing else", async () => {
    const migration: AddIncidentSlaOpenIndex1809188530000 =
      new AddIncidentSlaOpenIndex1809188530000();

    expect(migration.transaction).toBe(false);
    expect(
      await statementsOf((runner: QueryRunner) => {
        return migration.up(runner);
      }),
    ).toEqual([`online: ${CREATE}`]);
  });

  test("OnlineDdl reads the build as one it can run concurrently, its predicate kept", () => {
    const parsed: OnlineIndex = OnlineDdl.parseCreateIndex(CREATE);

    expect(parsed.name).toBe(NAME);
    expect(parsed.quotedTable).toBe(`"IncidentSla"`);
    expect(parsed.build).toContain("CREATE INDEX CONCURRENTLY");
    expect(parsed.build).toContain(`("_id") WHERE ${WHERE}`);
  });

  test("down() takes it away, online", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddIncidentSlaOpenIndex1809188530000().down(runner);
      }),
    ).toEqual([`online: DROP INDEX "public"."${NAME}"`]);
  });

  test("is registered once, after the migrations before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const names: Array<string> = registered.map((migration: unknown) => {
      return (migration as { name: string }).name;
    });

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === AddIncidentSlaOpenIndex1809188530000;
      }),
    ).toHaveLength(1);
    expect(
      names.indexOf("AddIncidentSlaOpenIndex1809188530000"),
    ).toBeGreaterThan(
      names.indexOf("AddAlertCreatedAtIndex1809188520000"),
    );
    expect(new AddIncidentSlaOpenIndex1809188530000().name).toBe(
      "AddIncidentSlaOpenIndex1809188530000",
    );
  });
});

describe("the model says the same", () => {
  test("IncidentSla declares (_id) on its open rows", () => {
    const declared: Array<IndexMetadataArgs> =
      getMetadataArgsStorage().indices.filter((index: IndexMetadataArgs) => {
        return (
          index.target === IncidentSla &&
          Array.isArray(index.columns) &&
          (index.columns as Array<string>).join(",") === "_id"
        );
      });

    expect(declared).toHaveLength(1);
    expect(declared[0]!.where).toBe(WHERE);
    expect(declared[0]!.unique).toBeFalsy();
  });
});
