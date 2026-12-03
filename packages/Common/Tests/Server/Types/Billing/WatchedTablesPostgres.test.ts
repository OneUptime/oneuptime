import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import WatchedTableMeteredPlan from "../../../../Server/Types/Billing/MeteredPlan/WatchedTableMeteredPlan";
import DataAssetKind from "../../../../Types/DataObservability/DataAssetKind";
import { DataStoreKind } from "../../../../Types/DataSecurity/DataStoreKind";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { DataSource } from "typeorm";

/*
 * THE WATCHED TABLES, COUNTED AND FOUND ON A REAL, MIGRATED POSTGRES
 * (#12370).
 *
 * WatchedTableMeteredPlan's two statements, run against the migrated
 * tables:
 *
 *   - WATCHED_TABLES_STATEMENT, what a project is billed for: its tables,
 *     not its views, not dropped and not deleted, in its databases being
 *     watched (table health on, not archived, not deleted) - one statement
 *     in place of a read of the project's stores and a count of their
 *     tables;
 *   - PROJECTS_TO_COUNT_STATEMENT, the projects the daily count visits:
 *     those with a watched table, and those whose last report had some
 *     (so that they report, once, that they have none), each once. A
 *     project that only has the stores Data Security keeps for its
 *     telemetry - most rows of DataStore, with no tables - is not among
 *     them.
 *
 * Opt in with RUN_POSTGRES_WATCHED_TABLES_TESTS=true against a database the
 * registered migrations have been applied to:
 *
 *   RUN_POSTGRES_WATCHED_TABLES_TESTS=true \
 *   WATCHED_TABLES_TEST_DATABASE_HOST=127.0.0.1 \
 *   WATCHED_TABLES_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Types/Billing/WatchedTablesPostgres.test.ts
 *
 * CI runs it in .github/workflows/postgres-schema-drift.yaml, right after
 * that job has applied every registered migration to an empty database. The
 * tables are structure-only clones (LIKE ... INCLUDING ALL) in a uniquely
 * named schema, first on the search_path, that is dropped afterwards; every
 * row is synthetic.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_WATCHED_TABLES_TESTS"] === "true"
    ? describe
    : describe.skip;

const SCHEMA_NAME_DASHES: RegExp = /-/g;
const DELETED_AT: Date = new Date("2026-11-30T00:00:00.000Z");

interface StoreSetup {
  kind?: DataStoreKind;
  isTableHealthEnabled?: boolean;
  isArchived?: boolean;
  deletedAt?: Date | null;
}

interface AssetSetup {
  assetKind?: DataAssetKind;
  isDropped?: boolean;
  deletedAt?: Date | null;
}

describePostgres(
  "the watched tables, counted and found against a migrated Postgres",
  () => {
    const schema: string = `watched_tables_${ObjectID.generate()
      .toString()
      .replace(SCHEMA_NAME_DASHES, "")}`;

    let database: DataSource;
    const projects: Map<string, string> = new Map();

    const project: (name: string) => string = (name: string): string => {
      const id: string | undefined = projects.get(name);

      if (!id) {
        throw new Error(`No project ${name} was set up.`);
      }

      return id;
    };

    const addProject: (
      name: string,
      setup?: {
        currentWatchedTablesCount?: number | null;
        deletedAt?: Date | null;
      },
    ) => Promise<void> = async (
      name: string,
      setup: {
        currentWatchedTablesCount?: number | null;
        deletedAt?: Date | null;
      } = {},
    ): Promise<void> => {
      const id: string = ObjectID.generate().toString();
      projects.set(name, id);

      await database.query(
        'INSERT INTO "Project" ("_id", "version", "name", "slug", "currentWatchedTablesCount", "deletedAt") VALUES ($1, 1, $2, $3, $4, $5)',
        [
          id,
          name,
          `${name}-${id}`,
          setup.currentWatchedTablesCount ?? null,
          setup.deletedAt || null,
        ],
      );
    };

    // A store of the project, and its tables, each with how it is set up.
    const addStore: (
      projectName: string,
      setup: StoreSetup,
      assets: Array<AssetSetup>,
    ) => Promise<void> = async (
      projectName: string,
      setup: StoreSetup,
      assets: Array<AssetSetup>,
    ): Promise<void> => {
      const storeId: string = ObjectID.generate().toString();

      await database.query(
        'INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "isTableHealthEnabled", "isArchived", "deletedAt") VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8)',
        [
          storeId,
          project(projectName),
          `${projectName} store`,
          `store-${storeId}`,
          setup.kind || DataStoreKind.PostgreSql,
          setup.isTableHealthEnabled ?? true,
          setup.isArchived ?? false,
          setup.deletedAt || null,
        ],
      );

      for (const asset of assets) {
        const assetId: string = ObjectID.generate().toString();

        await database.query(
          'INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "assetKey", "name", "assetKind", "isDropped", "deletedAt") VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8)',
          [
            assetId,
            project(projectName),
            storeId,
            `public.table_${assetId}`,
            `table_${assetId}`,
            asset.assetKind || DataAssetKind.Table,
            asset.isDropped ?? false,
            asset.deletedAt || null,
          ],
        );
      }
    };

    const tables: (count: number) => Array<AssetSetup> = (
      count: number,
    ): Array<AssetSetup> => {
      return Array.from({ length: count }, (): AssetSetup => {
        return {};
      });
    };

    const count: (name: string) => Promise<number> = async (
      name: string,
    ): Promise<number> => {
      return await WatchedTableMeteredPlan.countWatchedTables(
        new ObjectID(project(name)),
      );
    };

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host: process.env["WATCHED_TABLES_TEST_DATABASE_HOST"] || "localhost",
        port: Number(
          process.env["WATCHED_TABLES_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["WATCHED_TABLES_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        synchronize: false,
        extra: { options: `-c search_path=${schema},public` },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);

      for (const table of ["Project", "DataStore", "DataAsset"]) {
        await database.query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );
      }

      // A database being watched: what is billed, and what is not.
      await addProject("watching", { currentWatchedTablesCount: 3 });
      await addStore("watching", {}, [
        ...tables(3),
        { assetKind: DataAssetKind.View },
        { assetKind: DataAssetKind.MaterializedView },
        { isDropped: true },
        { deletedAt: DELETED_AT },
      ]);
      await addStore("watching", { isArchived: true }, tables(2));
      await addStore("watching", { isTableHealthEnabled: false }, tables(2));
      await addStore("watching", { deletedAt: DELETED_AT }, tables(2));
      // The stores Data Security keeps for its telemetry: no tables.
      await addStore("watching", { kind: DataStoreKind.TelemetryLogs }, []);

      await addProject("two databases");
      await addStore("two databases", {}, tables(2));
      await addStore("two databases", { kind: DataStoreKind.MySql }, tables(2));

      // Telemetry stores only, with table health on, as they all have it.
      await addProject("telemetry only");
      await addStore(
        "telemetry only",
        { kind: DataStoreKind.TelemetryLogs },
        [],
      );
      await addStore(
        "telemetry only",
        { kind: DataStoreKind.TelemetryTraces },
        [],
      );

      // Watched tables once, none now: reports that it owes nothing, once.
      await addProject("stopped watching", { currentWatchedTablesCount: 12 });
      await addStore("stopped watching", { isArchived: true }, tables(12));

      // Watched none, and its last report had none.
      await addProject("reported none", { currentWatchedTablesCount: 0 });
      await addStore("reported none", { isArchived: true }, tables(2));

      await addProject("views only");
      await addStore("views only", {}, [
        { assetKind: DataAssetKind.View },
        { assetKind: DataAssetKind.View },
      ]);

      await addProject("deleted", {
        currentWatchedTablesCount: 4,
        deletedAt: DELETED_AT,
      });
      await addStore("deleted", {}, tables(4));
    });

    beforeEach(() => {
      jest.restoreAllMocks();
      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database);
    });

    afterAll(async () => {
      jest.restoreAllMocks();

      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    test("bills the tables of the databases being watched: not views, dropped or deleted tables, nor archived, unwatched or deleted databases", async () => {
      // Three tables and a materialized view: only a view is free.
      expect(await count("watching")).toBe(4);
      expect(await count("two databases")).toBe(4);
    });

    test("a project with no database being watched has none", async () => {
      expect(await count("telemetry only")).toBe(0);
      expect(await count("stopped watching")).toBe(0);
      expect(await count("reported none")).toBe(0);
      expect(await count("views only")).toBe(0);
    });

    test("counts only the project asked about", async () => {
      expect(
        await WatchedTableMeteredPlan.countWatchedTables(ObjectID.generate()),
      ).toBe(0);
    });

    test("visits the projects that watch a table, and those whose last report had some, each once", async () => {
      const visited: Array<string> = (
        await WatchedTableMeteredPlan.getProjectIdsToCount()
      ).map((projectId: ObjectID): string => {
        return projectId.toString();
      });

      expect(visited.length).toBe(new Set(visited).size);

      const names: Array<string> = Array.from(projects.keys())
        .filter((name: string): boolean => {
          return visited.includes(project(name));
        })
        .sort();

      // Not "telemetry only", "reported none", "views only" or "deleted".
      expect(names).toEqual(["stopped watching", "two databases", "watching"]);
    });

    test("a project that reported it owes nothing is not visited again", async () => {
      await database.query(
        'UPDATE "Project" SET "currentWatchedTablesCount" = 0 WHERE "_id" = $1',
        [project("stopped watching")],
      );

      const visited: Array<string> = (
        await WatchedTableMeteredPlan.getProjectIdsToCount()
      ).map((projectId: ObjectID): string => {
        return projectId.toString();
      });

      expect(visited).not.toContain(project("stopped watching"));
      expect(visited).toContain(project("watching"));
    });
  },
);
