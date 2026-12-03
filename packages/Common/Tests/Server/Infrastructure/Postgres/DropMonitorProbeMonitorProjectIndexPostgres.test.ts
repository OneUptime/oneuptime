import Entities from "../../../../Models/DatabaseModels/Index";
import OnlineDdl from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { DropMonitorProbeMonitorProjectIndex1809188600000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188600000-DropMonitorProbeMonitorProjectIndex";
import logger from "../../../../Server/Utils/Logger";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { DataSource, DefaultNamingStrategy, QueryRunner } from "typeorm";

/*
 * MONITORPROBE'S ("monitorId", "projectId") INDEX GOES, ON POSTGRES
 * (#12208).
 *
 * Every probe claim moves a monitor probe's "nextPingAt", which is indexed,
 * so no claim is a HOT update: each one writes an entry into every index on
 * the table. ("monitorId", "projectId") led with the column
 * ("monitorId", "probeId") leads with, and a monitor has a row for each of
 * its probes - a handful - so the other one serves every read by the
 * monitor as well. This copies "MonitorProbe" with the indexes main had,
 * fills it with 10,000 monitors on two probes each, and then:
 *
 *   - runs DropMonitorProbeMonitorProjectIndex1809188600000 on the copy, as
 *     it is;
 *   - plans the reads by a monitor the app sends - alone, within its
 *     project, a page of monitors at once - and the database's own
 *     statement when a monitor is deleted (ON DELETE CASCADE, planned
 *     generic as the database plans it): each goes through
 *     ("monitorId", "probeId"), never the whole table.
 *
 * ProbeTablesHotUpdatesPostgres reads the entries a claim writes into the
 * table's indexes: four now, five with ("monitorId", "projectId").
 *
 * Opt in with RUN_POSTGRES_MONITOR_PROBE_INDEX_TESTS=true against a
 * Postgres migrated to the current head, e.g.
 *
 *   RUN_POSTGRES_MONITOR_PROBE_INDEX_TESTS=true \
 *   MONITOR_PROBE_INDEX_TEST_DATABASE_HOST=127.0.0.1 \
 *   MONITOR_PROBE_INDEX_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Infrastructure/Postgres/DropMonitorProbeMonitorProjectIndexPostgres.test.ts
 *
 * CI runs it in .github/workflows/postgres-schema-drift.yaml. Only the
 * table's definition and indexes are copied from public, into a uniquely
 * named schema that is dropped afterwards; every row is synthetic.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_MONITOR_PROBE_INDEX_TESTS"] === "true"
    ? describe
    : describe.skip;

const MONITORS: number = 10000;
const PROBES: number = 2;
const PROJECTS: number = 50;

const NAMING: DefaultNamingStrategy = new DefaultNamingStrategy();

// The index that goes, and the one that serves its reads.
const MONITOR_AND_PROJECT: string = NAMING.indexName("MonitorProbe", [
  "monitorId",
  "projectId",
]);
const MONITOR_AND_PROBE: string = NAMING.indexName("MonitorProbe", [
  "monitorId",
  "probeId",
]);

// The project's own index, which the planner may AND in as a bitmap.
const PROJECT: string = NAMING.indexName("MonitorProbe", ["projectId"]);

// pg_get_indexdef's " ON <table> USING ", to point at the copy.
const ON_TABLE: RegExp = / ON (?:public\.)?"?\w+"? USING /;

// Any value: a generic plan does not depend on it.
const ANY_ID: string = "00000000-0000-0000-0000-000000000000";

// Every node of a plan, depth first.
function nodesOf(plan: JSONObject): Array<JSONObject> {
  return [
    plan,
    ...((plan["Plans"] as Array<JSONObject> | undefined) || []).flatMap(
      (child: JSONObject): Array<JSONObject> => {
        return nodesOf(child);
      },
    ),
  ];
}

function indexesUsedBy(plan: JSONObject): Array<string> {
  return nodesOf(plan)
    .filter((node: JSONObject): boolean => {
      return typeof node["Index Name"] === "string";
    })
    .map((node: JSONObject): string => {
      return node["Index Name"] as string;
    });
}

function readsWholeTable(plan: JSONObject): boolean {
  return nodesOf(plan).some((node: JSONObject): boolean => {
    return node["Node Type"] === "Seq Scan";
  });
}

describePostgres(
  "MonitorProbe's (monitorId, projectId) index goes, on Postgres (#12208)",
  () => {
    const schema: string = `monitor_probe_index_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")}`;
    const table: string = `"${schema}"."MonitorProbe"`;
    let database: DataSource;

    const query: (sql: string, parameters?: Array<unknown>) => Promise<any> = (
      sql: string,
      parameters?: Array<unknown>,
    ): Promise<any> => {
      return database.query(sql, parameters);
    };

    // The copy's valid indexes, or public's, which the suite never changes.
    const indexNames: (of?: string) => Promise<Array<string>> = async (
      of: string = table,
    ): Promise<Array<string>> => {
      return (
        await query(
          `SELECT ic.relname AS name FROM pg_index i
             JOIN pg_class ic ON ic.oid = i.indexrelid
            WHERE i.indrelid = $1::regclass AND i.indisvalid
            ORDER BY 1`,
          [of],
        )
      ).map((row: { name: string }): string => {
        return row.name;
      });
    };

    const explain: (sql: string) => Promise<JSONObject> = async (
      sql: string,
    ): Promise<JSONObject> => {
      const rows: Array<{ "QUERY PLAN": Array<{ Plan: JSONObject }> }> =
        await query(`EXPLAIN (FORMAT JSON) ${sql}`);

      return rows[0]!["QUERY PLAN"][0]!.Plan;
    };

    // The database's own statement when a monitor is deleted.
    const planOfMonitorDelete: () => Promise<JSONObject> =
      async (): Promise<JSONObject> => {
        await query("SET plan_cache_mode = force_generic_plan");
        await query(
          `PREPARE monitor_deleted(uuid) AS
             DELETE FROM ONLY ${table} WHERE $1 OPERATOR(pg_catalog.=) "monitorId"`,
        );

        try {
          const rows: Array<{ "QUERY PLAN": Array<{ Plan: JSONObject }> }> =
            await query(
              `EXPLAIN (FORMAT JSON) EXECUTE monitor_deleted('${ANY_ID}')`,
            );

          return rows[0]!["QUERY PLAN"][0]!.Plan;
        } finally {
          await query("DEALLOCATE monitor_deleted");
          await query("SET plan_cache_mode = auto");
        }
      };

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["MONITOR_PROBE_INDEX_TEST_DATABASE_HOST"] || "localhost",
        port: Number(
          process.env["MONITOR_PROBE_INDEX_TEST_DATABASE_PORT"] ||
            process.env["DATABASE_PORT"] ||
            5432,
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["MONITOR_PROBE_INDEX_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema,
        synchronize: false,
        // One connection, its search_path on the copy.
        extra: { options: `-c search_path=${schema}`, max: 1 },
      });
      await database.initialize();
      await query(`CREATE SCHEMA "${schema}"`);

      await query(
        `CREATE TABLE ${table} (LIKE public."MonitorProbe" INCLUDING ALL EXCLUDING INDEXES)`,
      );

      // public's indexes, under their own names: the plans name them.
      const definitions: Array<{ definition: string }> = await query(
        `SELECT pg_get_indexdef(indexrelid) AS definition
           FROM pg_index WHERE indrelid = 'public."MonitorProbe"'::regclass`,
      );

      for (const { definition } of definitions) {
        if (!ON_TABLE.test(definition)) {
          throw new Error(
            `Cannot copy an index of MonitorProbe: ${definition}`,
          );
        }

        await query(definition.replace(ON_TABLE, ` ON ${table} USING `));
      }

      // Main's, whatever public has now.
      await query(
        `CREATE INDEX IF NOT EXISTS "${MONITOR_AND_PROJECT}" ON ${table} ("monitorId", "projectId")`,
      );

      // The page room the migrations leave, which LIKE does not copy.
      const options: Array<{ reloptions: Array<string> | null }> = await query(
        `SELECT reloptions FROM pg_class WHERE oid = 'public."MonitorProbe"'::regclass`,
      );

      for (const option of options[0]?.reloptions || []) {
        if (option.startsWith("fillfactor=")) {
          await query(`ALTER TABLE ${table} SET (${option})`);
        }
      }

      // A fixture names only what the statements touch.
      const required: Array<{ column_name: string }> = await query(
        `SELECT column_name FROM information_schema.columns
          WHERE table_schema = $1 AND table_name = 'MonitorProbe'
            AND is_nullable = 'NO' AND column_name <> '_id'`,
        [schema],
      );

      for (const column of required) {
        await query(
          `ALTER TABLE ${table} ALTER COLUMN "${column.column_name}" DROP NOT NULL`,
        );
      }

      // Each monitor on each probe, its project one of fifty.
      await query(
        `INSERT INTO ${table}
           ("_id", "projectId", "monitorId", "probeId", "isEnabled",
            "nextPingAt", "lastPingAt", "createdAt", "updatedAt", "version")
         SELECT md5('MonitorProbe-' || n)::uuid,
                md5('Project-' || ((n / ${PROBES}) % ${PROJECTS}))::uuid,
                md5('Monitor-' || (n / ${PROBES}))::uuid,
                md5('Probe-' || (n % ${PROBES}))::uuid,
                true, now(), now(), now(), now(), 1
           FROM generate_series(0, ${MONITORS * PROBES - 1}) AS n`,
      );
      await query(`ANALYZE ${table}`);
      // Copying and filling the table outlasts the 60 s default on a busy runner.
    }, 600_000);

    afterAll(async () => {
      if (database?.isInitialized) {
        await query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    beforeEach(() => {
      for (const level of ["debug", "info", "warn"] as const) {
        jest.spyOn(logger, level).mockImplementation((() => {
          return undefined;
        }) as never);
      }
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    test("without the migration, as main had it, the table has five indexes, (monitorId, projectId) among them", async () => {
      const indexes: Array<string> = await indexNames();

      expect(indexes).toContain(MONITOR_AND_PROJECT);
      expect(indexes).toContain(MONITOR_AND_PROBE);
      expect(indexes).toHaveLength(5);
    });

    test("the migration drops the index online, on the copy, as it is: four are left", async () => {
      const runner: QueryRunner = database.createQueryRunner();
      const dropIndex: typeof OnlineDdl.dropIndex =
        OnlineDdl.dropIndex.bind(OnlineDdl);
      const publicIndexesBefore: Array<string> = await indexNames(
        'public."MonitorProbe"',
      );

      // Its DROP INDEX statement names public's index: the copy's instead.
      jest.spyOn(OnlineDdl, "dropIndex").mockImplementation(((
        queryRunner: QueryRunner,
        statement: string,
      ): Promise<void> => {
        return dropIndex(
          queryRunner,
          statement.split(`"public".`).join(`"${schema}".`),
        );
      }) as typeof OnlineDdl.dropIndex);

      try {
        await runner.connect();
        await new DropMonitorProbeMonitorProjectIndex1809188600000().up(runner);
      } finally {
        await runner.release();
      }

      expect(await indexNames('public."MonitorProbe"')).toEqual(
        publicIndexesBefore,
      );

      const left: Array<string> = await indexNames();

      expect(left).not.toContain(MONITOR_AND_PROJECT);
      expect(left).toContain(MONITOR_AND_PROBE);
      expect(left).toHaveLength(4);
    });

    test("a monitor's probes, read by the monitor alone, go through (monitorId, probeId)", async () => {
      // MonitorService's refresh of whether a monitor still has a probe, and the like.
      const plan: JSONObject = await explain(
        `SELECT "_id", "probeId", "isEnabled" FROM ${table}
          WHERE "monitorId" = md5('Monitor-7')::uuid AND "deletedAt" IS NULL`,
      );

      expect({
        indexes: indexesUsedBy(plan),
        readsWholeTable: readsWholeTable(plan),
      }).toEqual({ indexes: [MONITOR_AND_PROBE], readsWholeTable: false });
    });

    test("a monitor's probes in its project, newest first, as the dashboard lists them, go through (monitorId, probeId)", async () => {
      const plan: JSONObject = await explain(
        `SELECT "_id", "probeId", "isEnabled", "lastPingAt" FROM ${table}
          WHERE "projectId" = md5('Project-7')::uuid
            AND "monitorId" = md5('Monitor-7')::uuid
            AND "deletedAt" IS NULL
          ORDER BY "createdAt" DESC LIMIT 10 OFFSET 0`,
      );

      expect({
        indexes: indexesUsedBy(plan),
        readsWholeTable: readsWholeTable(plan),
      }).toEqual({ indexes: [MONITOR_AND_PROBE], readsWholeTable: false });
    });

    test("a page of monitors' probes in their project, as the monitor list reads them, goes through (monitorId, probeId)", async () => {
      const monitors: string = Array.from(
        { length: 20 },
        (_value: unknown, position: number): string => {
          return `md5('Monitor-${position * PROJECTS + 7}')::uuid`;
        },
      ).join(", ");

      const plan: JSONObject = await explain(
        `SELECT "_id", "monitorId", "isEnabled", "lastPingAt" FROM ${table}
          WHERE "projectId" = md5('Project-7')::uuid
            AND "monitorId" = ANY(ARRAY[${monitors}])
            AND "deletedAt" IS NULL`,
      );
      const indexes: Array<string> = indexesUsedBy(plan);

      /*
       * The monitors' rows come from (monitorId, probeId). The planner may
       * AND the project's own index in as a bitmap (BitmapAnd), which a
       * project of a few hundred rows makes cheap; it never needs
       * (monitorId, projectId), and no read takes the whole table.
       */
      expect(indexes).toContain(MONITOR_AND_PROBE);
      expect(
        indexes.filter((index: string): boolean => {
          return index !== MONITOR_AND_PROBE && index !== PROJECT;
        }),
      ).toEqual([]);
      expect(readsWholeTable(plan)).toBe(false);
    });

    test("deleting a monitor deletes its probes' rows through (monitorId, probeId), as the database plans it", async () => {
      const plan: JSONObject = await planOfMonitorDelete();

      expect({
        indexes: indexesUsedBy(plan),
        readsWholeTable: readsWholeTable(plan),
      }).toEqual({ indexes: [MONITOR_AND_PROBE], readsWholeTable: false });
    });
  },
);
