import Alert from "../../../../Models/DatabaseModels/Alert";
import Incident from "../../../../Models/DatabaseModels/Incident";
import OnlineDdl from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { AddAgentlessHostCollectionIndexesAndKeys1809350010000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809350010000-AddAgentlessHostCollectionIndexesAndKeys";
import { OptimizeAlertAndIncidentCountIndexes1809351000000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809351000000-OptimizeAlertAndIncidentCountIndexes";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import {
  DefaultNamingStrategy,
  QueryRunner,
  getMetadataArgsStorage,
} from "typeorm";
import type { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * SQL-contract, OnlineDdl safety, and UNSYNCHRONIZED_INDEX metadata
 * verification for OptimizeAlertAndIncidentCountIndexes1809351000000 (#11923).
 */

const namingStrategy: DefaultNamingStrategy = new DefaultNamingStrategy();

const OLD_ALERT_STATE_INDEX: string = namingStrategy.indexName("Alert", [
  "projectId",
  "currentAlertStateId",
]);
const OLD_INCIDENT_STATE_INDEX: string = namingStrategy.indexName("Incident", [
  "projectId",
  "currentIncidentStateId",
]);

interface NewIndexSpec {
  model: new () => unknown;
  table: "Alert" | "Incident";
  name: string;
  columns: Array<string>;
  createSql: string;
  concurrentBuildSql: string;
}

const NEW_INDEXES: ReadonlyArray<NewIndexSpec> = [
  {
    model: Alert,
    table: "Alert",
    name: "IDX_alert_state_project_active",
    columns: ["currentAlertStateId", "projectId"],
    createSql: `CREATE INDEX "IDX_alert_state_project_active" ON "Alert" ("currentAlertStateId", "projectId") INCLUDE ("isPrivate", "_id") WHERE "deletedAt" IS NULL`,
    concurrentBuildSql: `CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_alert_state_project_active" ON "Alert" ("currentAlertStateId", "projectId") INCLUDE ("isPrivate", "_id") WHERE "deletedAt" IS NULL`,
  },
  {
    model: Alert,
    table: "Alert",
    name: "IDX_alert_project_active_count",
    columns: ["projectId", "isPrivate"],
    createSql: `CREATE INDEX "IDX_alert_project_active_count" ON "Alert" ("projectId", "isPrivate") INCLUDE ("_id") WHERE "deletedAt" IS NULL`,
    concurrentBuildSql: `CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_alert_project_active_count" ON "Alert" ("projectId", "isPrivate") INCLUDE ("_id") WHERE "deletedAt" IS NULL`,
  },
  {
    model: Incident,
    table: "Incident",
    name: "IDX_incident_state_project_active",
    columns: ["currentIncidentStateId", "projectId"],
    createSql: `CREATE INDEX "IDX_incident_state_project_active" ON "Incident" ("currentIncidentStateId", "projectId") INCLUDE ("isPrivate", "_id") WHERE "deletedAt" IS NULL`,
    concurrentBuildSql: `CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_incident_state_project_active" ON "Incident" ("currentIncidentStateId", "projectId") INCLUDE ("isPrivate", "_id") WHERE "deletedAt" IS NULL`,
  },
  {
    model: Incident,
    table: "Incident",
    name: "IDX_incident_project_active_count",
    columns: ["projectId", "isPrivate"],
    createSql: `CREATE INDEX "IDX_incident_project_active_count" ON "Incident" ("projectId", "isPrivate") INCLUDE ("_id") WHERE "deletedAt" IS NULL`,
    concurrentBuildSql: `CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_incident_project_active_count" ON "Incident" ("projectId", "isPrivate") INCLUDE ("_id") WHERE "deletedAt" IS NULL`,
  },
];

async function recordStatements(
  run: (runner: QueryRunner) => Promise<void>,
  isTransactionActive: boolean,
): Promise<Array<string>> {
  const statements: Array<string> = [];

  for (const method of ["createIndex", "dropIndex"] as const) {
    jest.spyOn(OnlineDdl, method).mockImplementation((async (
      _runner: QueryRunner,
      sql: string,
    ) => {
      statements.push(`${method}:${sql}`);
    }) as never);
  }

  await run({
    isTransactionActive,
    query: (sql: string): Promise<undefined> => {
      statements.push(`query:${sql}`);
      return Promise.resolve(undefined);
    },
  } as unknown as QueryRunner);

  return statements;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("OptimizeAlertAndIncidentCountIndexes1809351000000", () => {
  test("matches TypeORM's exact names for the superseded non-partial indexes", () => {
    expect(OLD_ALERT_STATE_INDEX).toBe("IDX_0c7286dfa90fd7d8201ec6f217");
    expect(OLD_INCIDENT_STATE_INDEX).toBe("IDX_d846ce00a02d1073efc07178fa");
  });

  test("runs outside a transaction, builds all four partial covering indexes online before dropping the two superseded ones", async () => {
    const migration: OptimizeAlertAndIncidentCountIndexes1809351000000 =
      new OptimizeAlertAndIncidentCountIndexes1809351000000();

    expect(migration.name).toBe(
      "OptimizeAlertAndIncidentCountIndexes1809351000000",
    );
    expect(migration.transaction).toBe(false);

    for (const spec of NEW_INDEXES) {
      expect(spec.name.length).toBeLessThanOrEqual(63);
      const parsed: ReturnType<typeof OnlineDdl.parseCreateIndex> =
        OnlineDdl.parseCreateIndex(spec.createSql);

      expect(parsed.name).toBe(spec.name);
      expect(parsed.quotedTable).toBe(`"${spec.table}"`);
      expect(parsed.build).toBe(spec.concurrentBuildSql);
    }

    const upStatements: Array<string> = await recordStatements(
      (runner: QueryRunner) => {
        return migration.up(runner);
      },
      false,
    );

    expect(upStatements).toEqual([
      ...NEW_INDEXES.map((spec: NewIndexSpec): string => {
        return `createIndex:${spec.createSql}`;
      }),
      `dropIndex:DROP INDEX "public"."${OLD_ALERT_STATE_INDEX}"`,
      `dropIndex:DROP INDEX "public"."${OLD_INCIDENT_STATE_INDEX}"`,
    ]);
  });

  test("down() restores both non-partial indexes before dropping the four partial covering indexes", async () => {
    const migration: OptimizeAlertAndIncidentCountIndexes1809351000000 =
      new OptimizeAlertAndIncidentCountIndexes1809351000000();

    const downStatements: Array<string> = await recordStatements(
      (runner: QueryRunner) => {
        return migration.down(runner);
      },
      true,
    );

    expect(downStatements).toEqual([
      `query:CREATE INDEX "${OLD_INCIDENT_STATE_INDEX}" ON "Incident" ("projectId", "currentIncidentStateId") `,
      `query:CREATE INDEX "${OLD_ALERT_STATE_INDEX}" ON "Alert" ("projectId", "currentAlertStateId") `,
      ...[...NEW_INDEXES].reverse().map((spec: NewIndexSpec): string => {
        return `dropIndex:DROP INDEX "public"."${spec.name}"`;
      }),
    ]);
  });

  test("Alert and Incident declare all four partial covering indexes with synchronize=false and drop the superseded non-partial declarations", () => {
    const allIndices: Array<IndexMetadataArgs> =
      getMetadataArgsStorage().indices;

    for (const spec of NEW_INDEXES) {
      const matching: Array<IndexMetadataArgs> = allIndices.filter(
        (idx: IndexMetadataArgs): boolean => {
          return (
            idx.target === spec.model &&
            idx.name === spec.name &&
            idx.synchronize === false &&
            idx.where === '"deletedAt" IS NULL' &&
            Array.isArray(idx.columns) &&
            JSON.stringify(idx.columns) === JSON.stringify(spec.columns)
          );
        },
      );

      expect(matching).toHaveLength(1);
    }

    const oldAlertDeclared: Array<IndexMetadataArgs> = allIndices.filter(
      (idx: IndexMetadataArgs): boolean => {
        return (
          idx.target === Alert &&
          Array.isArray(idx.columns) &&
          JSON.stringify(idx.columns) ===
            JSON.stringify(["projectId", "currentAlertStateId"]) &&
          !idx.where
        );
      },
    );
    expect(oldAlertDeclared).toEqual([]);

    const oldIncidentDeclared: Array<IndexMetadataArgs> = allIndices.filter(
      (idx: IndexMetadataArgs): boolean => {
        return (
          idx.target === Incident &&
          Array.isArray(idx.columns) &&
          JSON.stringify(idx.columns) ===
            JSON.stringify(["projectId", "currentIncidentStateId"]) &&
          !idx.where
        );
      },
    );
    expect(oldIncidentDeclared).toEqual([]);
  });

  test("is registered once in SchemaMigrations/Index.ts after the previous latest migration", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === OptimizeAlertAndIncidentCountIndexes1809351000000;
      }),
    ).toHaveLength(1);
    expect(
      registered.indexOf(OptimizeAlertAndIncidentCountIndexes1809351000000),
    ).toBeGreaterThan(
      registered.indexOf(AddAgentlessHostCollectionIndexesAndKeys1809350010000),
    );
  });

  test("up() is idempotent when all four partial covering indexes are already valid", async () => {
    const migration: OptimizeAlertAndIncidentCountIndexes1809351000000 =
      new OptimizeAlertAndIncidentCountIndexes1809351000000();

    const executedClientStatements: Array<string> = [];
    const runner: QueryRunner = {
      isTransactionActive: false,
      query: jest.fn(async (sql: string, params?: Array<unknown>) => {
        if (sql.includes("FROM pg_index")) {
          const indexName: string = String(params?.[1] || "");
          return [
            {
              isValid: true,
              isBuilding: false,
              regclass: `"${indexName}"`,
            },
          ];
        }
        return [];
      }),
      connect: jest.fn(async () => {
        return {
          query: jest.fn(async (config: { text: string }) => {
            executedClientStatements.push(config.text);
            return {};
          }),
        };
      }),
    } as unknown as QueryRunner;

    await migration.up(runner);

    // None of the four valid indexes are rebuilt; only the two superseded indexes are dropped online.
    expect(executedClientStatements).toEqual([
      `DROP INDEX CONCURRENTLY IF EXISTS "public"."${OLD_ALERT_STATE_INDEX}"`,
      `DROP INDEX CONCURRENTLY IF EXISTS "public"."${OLD_INCIDENT_STATE_INDEX}"`,
    ]);
  });

  test("up() recovers from a leftover INVALID index before rebuilding online", async () => {
    const migration: OptimizeAlertAndIncidentCountIndexes1809351000000 =
      new OptimizeAlertAndIncidentCountIndexes1809351000000();

    const states: Map<string, "invalid" | "missing" | "valid"> = new Map(
      NEW_INDEXES.map((spec: NewIndexSpec): [string, "invalid"] => {
        return [spec.name, "invalid"];
      }),
    );
    const controlQueries: Array<string> = [];
    const clientStatements: Array<string> = [];

    const runner: QueryRunner = {
      isTransactionActive: false,
      query: jest.fn(async (sql: string, params?: Array<unknown>) => {
        if (sql.includes("FROM pg_index")) {
          const indexName: string = String(params?.[1] || "");
          const current: "invalid" | "missing" | "valid" =
            states.get(indexName) || "missing";

          if (current === "missing") {
            return [];
          }

          return [
            {
              isValid: current === "valid",
              isBuilding: false,
              regclass: `"public"."${indexName}"`,
            },
          ];
        }

        controlQueries.push(sql);
        return [];
      }),
      connect: jest.fn(async () => {
        return {
          query: jest.fn(async (config: { text: string }) => {
            clientStatements.push(config.text);
            for (const spec of NEW_INDEXES) {
              if (
                config.text.startsWith("DROP INDEX CONCURRENTLY") &&
                config.text.includes(`"${spec.name}"`)
              ) {
                states.set(spec.name, "missing");
              } else if (
                config.text.startsWith("CREATE INDEX CONCURRENTLY") &&
                config.text.includes(`"${spec.name}"`)
              ) {
                states.set(spec.name, "valid");
              }
            }
            return {};
          }),
        };
      }),
    } as unknown as QueryRunner;

    await migration.up(runner);

    expect(clientStatements).toEqual([
      ...NEW_INDEXES.flatMap((spec: NewIndexSpec): Array<string> => {
        return [
          `DROP INDEX CONCURRENTLY IF EXISTS "public"."${spec.name}"`,
          spec.concurrentBuildSql,
        ];
      }),
      `DROP INDEX CONCURRENTLY IF EXISTS "public"."${OLD_ALERT_STATE_INDEX}"`,
      `DROP INDEX CONCURRENTLY IF EXISTS "public"."${OLD_INCIDENT_STATE_INDEX}"`,
    ]);
    expect(controlQueries).toContain("SET statement_timeout = DEFAULT");
    expect(controlQueries).toContain("SET lock_timeout = DEFAULT");
  });

  test("up() refuses to run inside an active transaction", async () => {
    const migration: OptimizeAlertAndIncidentCountIndexes1809351000000 =
      new OptimizeAlertAndIncidentCountIndexes1809351000000();

    const runner: QueryRunner = {
      isTransactionActive: true,
      query: jest.fn(),
      connect: jest.fn(),
    } as unknown as QueryRunner;

    await expect(migration.up(runner)).rejects.toThrow(
      "OnlineDdl cannot run inside a transaction",
    );
  });
});
