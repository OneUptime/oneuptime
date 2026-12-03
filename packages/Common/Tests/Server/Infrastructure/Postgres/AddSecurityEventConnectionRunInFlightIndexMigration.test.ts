import SecurityEventConnectionRun from "../../../../Models/DatabaseModels/SecurityEventConnectionRun";
import OnlineDdl, {
  OnlineIndex,
} from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { AddSecurityEventConnectionRunInFlightIndex1809188720000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188720000-AddSecurityEventConnectionRunInFlightIndex";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { SECURITY_EVENT_CONNECTION_RUN_ACTIVE_STATUSES } from "../../../../Types/SecurityEvent/Connectors/SecurityEventConnectionDiagnostics";
import {
  DefaultNamingStrategy,
  QueryRunner,
  getMetadataArgsStorage,
} from "typeorm";
import type { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * THE INDEX OF A SECURITY EVENT CONNECTION'S RUNS IN FLIGHT (#12204).
 *
 * Every minute the stale-run sweep reads every project's runs still queued
 * or running that were last written over 20 minutes ago, and every enqueue
 * - and every connection test's schedule check - reads its connection's
 * run in flight, if any. Neither status nor updatedAt was indexed: the
 * sweep read every run ever kept, and an enqueue every run of its
 * connection. This index holds the runs in flight only, by connection.
 *
 * Named as TypeORM names it from the model's declaration, so the schema
 * drift check finds nothing to change, and built online, outside a
 * transaction (OnlineDdl): SecurityEventConnectionRun already holds data.
 * Pure SQL-contract assertions against a fake QueryRunner; OnlineDdl's own
 * steps are recorded as "online: <statement>". That Postgres builds the
 * very index the model declares, and reads the runs in flight from it, is
 * shown on Postgres (SecurityEventConnectionRunsPostgres.test.ts).
 */

const NAME: string = "IDX_3b339588d553be6d6bd02b4250";
const COLUMNS: Array<string> = ["securityEventConnectionId", "updatedAt"];
const WHERE: string = `"status" IN ('queued', 'running') AND "deletedAt" IS NULL`;
const CREATE: string = `CREATE INDEX "${NAME}" ON "SecurityEventConnectionRun" ("securityEventConnectionId", "updatedAt") WHERE ${WHERE}`;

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

describe("AddSecurityEventConnectionRunInFlightIndex1809188720000", () => {
  test("the index is named as TypeORM names it: the drift check finds nothing", () => {
    expect(
      new DefaultNamingStrategy().indexName(
        "SecurityEventConnectionRun",
        COLUMNS,
        WHERE,
      ),
    ).toBe(NAME);
  });

  test("its condition is exactly the statuses of a run in flight, and not deleted", () => {
    expect(WHERE).toBe(
      `"status" IN (${SECURITY_EVENT_CONNECTION_RUN_ACTIVE_STATUSES.map(
        (status: string): string => {
          return `'${status}'`;
        },
      ).join(", ")}) AND "deletedAt" IS NULL`,
    );
  });

  test("builds it online, outside a transaction, by connection first - and nothing else", async () => {
    const migration: AddSecurityEventConnectionRunInFlightIndex1809188720000 =
      new AddSecurityEventConnectionRunInFlightIndex1809188720000();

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
    expect(parsed.quotedTable).toBe(`"SecurityEventConnectionRun"`);
    expect(parsed.build).toContain("CREATE INDEX CONCURRENTLY");
    expect(parsed.build).toContain(
      `("securityEventConnectionId", "updatedAt") WHERE ${WHERE}`,
    );
  });

  test("down() takes it away, online", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddSecurityEventConnectionRunInFlightIndex1809188720000().down(
          runner,
        );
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
        return (
          candidate === AddSecurityEventConnectionRunInFlightIndex1809188720000
        );
      }),
    ).toHaveLength(1);
    expect(
      names.indexOf("AddKubernetesInventoryResourceVersions1809188710000"),
    ).toBeGreaterThanOrEqual(0);
    expect(
      names.indexOf("AddSecurityEventConnectionRunInFlightIndex1809188720000"),
    ).toBeGreaterThan(
      names.indexOf("AddKubernetesInventoryResourceVersions1809188710000"),
    );
    expect(
      new AddSecurityEventConnectionRunInFlightIndex1809188720000().name,
    ).toBe("AddSecurityEventConnectionRunInFlightIndex1809188720000");
  });
});

describe("the model says the same", () => {
  test("SecurityEventConnectionRun declares (securityEventConnectionId, updatedAt) on its runs in flight, and no other partial index", () => {
    const partial: Array<IndexMetadataArgs> =
      getMetadataArgsStorage().indices.filter((index: IndexMetadataArgs) => {
        return (
          index.target === SecurityEventConnectionRun && Boolean(index.where)
        );
      });

    expect(partial).toHaveLength(1);
    expect(partial[0]!.columns).toEqual(COLUMNS);
    expect(partial[0]!.where).toBe(WHERE);
    expect(partial[0]!.unique).toBeFalsy();
  });
});
