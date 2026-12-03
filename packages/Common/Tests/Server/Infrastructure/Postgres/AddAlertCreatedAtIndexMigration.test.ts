import Alert from "../../../../Models/DatabaseModels/Alert";
import OnlineDdl, {
  OnlineIndex,
} from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { AddFullCheckRetention1809188510000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188510000-AddFullCheckRetention";
import { AddAlertCreatedAtIndex1809188520000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188520000-AddAlertCreatedAtIndex";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import {
  AGED_CHECK_TIME_COLUMNS,
  buildPageCandidatesStatement,
  buildPageEndStatement,
} from "../../../../Server/Utils/Retention/AgedStoredChecks";
import { StoredLogTable } from "../../../../Server/Utils/Retention/StoredLogScreenshots";
import {
  DefaultNamingStrategy,
  QueryRunner,
  getMetadataArgsStorage,
} from "typeorm";
import type { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * THE INDEX THE HOURLY TRIM OF AGED CHECKS WALKS ALERTS BY (#12203).
 *
 * Monitor:TrimAgedStoredChecks (AgedStoredChecks) walks each table that
 * keeps a check by its age, from where its last run stopped to the cutoff:
 * `"createdAt" < $cutoff AND ("createdAt", "_id") > ($at, $id) ORDER BY
 * "createdAt", "_id"`, a page at a time. The timelines have an index on
 * "startsAt" and "Incident" one on "declaredAt"; "Alert" had only
 * ("projectId", "createdAt"), which serves one project's alerts, so each
 * page would have read the table. This gives it one on "createdAt".
 *
 * Named as TypeORM names it from the model's declaration, so the schema
 * drift check finds nothing to change, and built online, outside a
 * transaction (OnlineDdl): "Alert" already holds data, and alerts are
 * opened and changed while it builds. Pure SQL-contract assertions against
 * a fake QueryRunner; OnlineDdl's own steps are recorded as
 * "online: <statement>". AgedStoredChecksPostgres.test.ts shows the walk's
 * reads use it.
 */

const NAME: string = "IDX_c995c4c2ae4e76938782735439";
const CREATE: string = `CREATE INDEX "${NAME}" ON "Alert" ("createdAt") `;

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

describe("AddAlertCreatedAtIndex1809188520000", () => {
  test("the index is named as TypeORM names it: the drift check finds nothing", () => {
    expect(new DefaultNamingStrategy().indexName("Alert", ["createdAt"])).toBe(
      NAME,
    );
  });

  test("builds it online, outside a transaction - and nothing else", async () => {
    const migration: AddAlertCreatedAtIndex1809188520000 =
      new AddAlertCreatedAtIndex1809188520000();

    expect(migration.transaction).toBe(false);
    expect(
      await statementsOf((runner: QueryRunner) => {
        return migration.up(runner);
      }),
    ).toEqual([`online: ${CREATE}`]);
  });

  test("OnlineDdl reads the build as one it can run concurrently", () => {
    const parsed: OnlineIndex = OnlineDdl.parseCreateIndex(CREATE);

    expect(parsed.name).toBe(NAME);
    expect(parsed.quotedTable).toBe(`"Alert"`);
    expect(parsed.build).toContain("CREATE INDEX CONCURRENTLY");
    expect(parsed.build).toContain(`("createdAt")`);
  });

  test("down() drops it, as TypeORM reverts a migration: in a transaction", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddAlertCreatedAtIndex1809188520000().down(runner);
      }),
    ).toEqual([`DROP INDEX "public"."${NAME}"`]);
  });

  test("is registered once, after the migrations before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const names: Array<string> = registered.map((migration: unknown) => {
      return (migration as { name: string }).name;
    });

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === AddAlertCreatedAtIndex1809188520000;
      }),
    ).toHaveLength(1);
    expect(registered.indexOf(AddAlertCreatedAtIndex1809188520000)).toBe(
      registered.indexOf(AddFullCheckRetention1809188510000) + 1,
    );
    expect(new AddAlertCreatedAtIndex1809188520000().name).toBe(
      "AddAlertCreatedAtIndex1809188520000",
    );
    expect(names.indexOf("AddAlertCreatedAtIndex1809188520000")).toBe(
      registered.indexOf(AddAlertCreatedAtIndex1809188520000),
    );
  });
});

describe("the model and the walk say the same", () => {
  test("Alert declares an index on createdAt alone", () => {
    const declared: Array<IndexMetadataArgs> =
      getMetadataArgsStorage().indices.filter((index: IndexMetadataArgs) => {
        return (
          index.target === Alert &&
          Array.isArray(index.columns) &&
          (index.columns as Array<string>).join(",") === "createdAt"
        );
      });

    expect(declared).toHaveLength(1);
    expect(declared[0]!.unique).toBeFalsy();
    expect(declared[0]!.where).toBeFalsy();
  });

  test("the walk of alerts reads them by createdAt, then id: the order the index gives, the id breaking ties", () => {
    expect(AGED_CHECK_TIME_COLUMNS[StoredLogTable.Alert]).toBe("createdAt");

    const before: Date = new Date("2026-09-02T12:00:00.000Z");

    for (const sql of [
      buildPageEndStatement({ table: StoredLogTable.Alert, before }).sql,
      buildPageCandidatesStatement({ table: StoredLogTable.Alert, before }).sql,
    ]) {
      expect(sql).toContain(`t."createdAt" < $1::timestamptz`);
      expect(sql).toContain(`ORDER BY t."createdAt" ASC, t."_id" ASC`);
    }
  });
});
