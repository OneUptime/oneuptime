import Entities from "../../../../Models/DatabaseModels/Index";
import OnlineDdl from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { DropIndexesRepeatingAUniqueKey1809188760000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188760000-DropIndexesRepeatingAUniqueKey";
import { DropRedundantTimelineAndFeedIndexes1809188770000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188770000-DropRedundantTimelineAndFeedIndexes";
import { DropIndexesLeadingAnotherIndex1809188780000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188780000-DropIndexesLeadingAnotherIndex";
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
import fs from "fs";
import { DataSource, MigrationInterface, QueryRunner } from "typeorm";

/*
 * THE INDEXES #12209 DROPS GO, AND EVERY READ THEY SERVED KEEPS AN INDEX, ON
 * POSTGRES.
 *
 * Three migrations drop 334 indexes whose reads another index of the same
 * table serves: one beside a unique key on the same columns (a slug, a
 * token), a single column that leads a composite, and the timeline triples
 * (parent, "projectId", "startsAt") beside (parent, "startsAt"), as a
 * parent belongs to one project. This copies every table they touch, with
 * public's indexes and the dropped ones built again, fills each with
 * synthetic rows, and then, before and after running the three migrations
 * on the copies as they are:
 *
 *   - plans the read each dropped index served - its columns equal to a
 *     value, planned generic, as the app's queries and the database's own
 *     statements reach it - and, where the column has a foreign key, the
 *     database's own statement when the row it points at is deleted
 *     (ON DELETE CASCADE / SET NULL), or checked (NO ACTION): before, an
 *     index; after, the index whose columns lead with the same ones, never
 *     the whole table, at no more than a little over the cost;
 *   - runs the reads #12209 names, as the app sends them: a feed by its
 *     incident, newest first; a timeline by its monitor, project and range,
 *     and its newest row; a status page's subscribers. After: through an
 *     index that leads with the parent, never the whole table, the same rows
 *     from as many pages (one more at most), and sorted only if it was. They
 *     are compared by what they read, not by the planner's estimate (runOf
 *     says why).
 *
 * Opt in with RUN_POSTGRES_REDUNDANT_INDEX_TESTS=true against a Postgres
 * migrated to the current head, e.g.
 *
 *   RUN_POSTGRES_REDUNDANT_INDEX_TESTS=true \
 *   REDUNDANT_INDEX_TEST_DATABASE_HOST=127.0.0.1 \
 *   REDUNDANT_INDEX_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Infrastructure/Postgres/DropRedundantIndexesPostgres.test.ts
 *
 * REDUNDANT_INDEX_TEST_PLANS_FILE=<path> keeps every read's plan, before
 * and after, one read a line. CI runs it in
 * .github/workflows/postgres-schema-drift.yaml. Only the tables' columns and
 * indexes are copied from public, into a uniquely named schema that is
 * dropped afterwards; every row is synthetic.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_REDUNDANT_INDEX_TESTS"] === "true"
    ? describe
    : describe.skip;

const MIGRATIONS: Array<MigrationInterface> = [
  new DropIndexesRepeatingAUniqueKey1809188760000(),
  new DropRedundantTimelineAndFeedIndexes1809188770000(),
  new DropIndexesLeadingAnotherIndex1809188780000(),
];

// Rows in each copy, ten to each value of a column a dropped index led with.
const ROWS: number = 10000;
const ROWS_PER_VALUE: number = 10;

// After, a read may cost a little more: the longer index is wider.
const COST_ALLOWANCE: number = 1.5;

// After, a read #12209 names may read a page more: the longer index's.
const PAGE_ALLOWANCE: number = 1;

/*
 * The tables of the reads #12209 names, filled as the app fills them: a
 * parent's rows together, each parent in one project of the two, a
 * timeline's rows one after the other with the newest still open. A project
 * holds many parents, as on a server, so the planner reads the parent's
 * index, not one of the project's beside it. Row n of generate_series.
 */
function timelineOf(parent: string): Record<string, string> {
  return {
    [parent]: `md5('Parent-' || (n / 50))::uuid`,
    projectId: `md5('Project-' || ((n / 50) % 2))::uuid`,
    startsAt: `timestamp '2026-01-01' + (n % 50) * interval '1 hour'`,
    endsAt: `CASE WHEN n % 50 = 49 THEN NULL ELSE timestamp '2026-01-01' + (n % 50 + 1) * interval '1 hour' END`,
  };
}

const SHAPED_ROWS: Record<string, Record<string, string>> = {
  IncidentFeed: {
    incidentId: `md5('Incident-' || (n / 20))::uuid`,
    projectId: `md5('Project-' || ((n / 20) % 2))::uuid`,
    postedAt: `timestamp '2026-01-01' + n * interval '1 minute'`,
  },
  MonitorStatusTimeline: timelineOf("monitorId"),
  IncidentStateTimeline: timelineOf("incidentId"),
  NetworkSiteStatusTimeline: timelineOf("siteId"),
  StatusPageSubscriber: {
    statusPageId: `md5('StatusPage-' || (n / 100))::uuid`,
    projectId: `md5('Project-' || ((n / 100) % 2))::uuid`,
    subscriberEmail: `'subscriber-' || n || '@example.com'`,
    createdAt: `timestamp '2026-01-01' + n * interval '1 minute'`,
  },
};

// The timeline triples: (parent, "projectId", "startsAt"), beside (parent, "startsAt").
function isTriple(index: DroppedIndex): boolean {
  return (
    index.columns.length === 3 &&
    index.columns[1] === "projectId" &&
    index.columns[2] === "startsAt"
  );
}

// pg_get_indexdef's " ON <table> USING ", to point at the copy.
const ON_TABLE: RegExp = / ON (?:public\.)?"?\w+"? USING /;

// The generator's CREATE INDEX, as down() builds a dropped index again.
const CREATE_INDEX: RegExp =
  /^CREATE (UNIQUE )?INDEX "(\w+)" ON "(\w+)" \(([^)]+)\)\s*$/;

interface DroppedIndex {
  migration: string;
  name: string;
  table: string;
  columns: Array<string>;
  unique: boolean;
  statement: string;
}

interface Plan {
  indexes: Array<string>;
  readsWholeTable: boolean;
  sorts: boolean;
  cost: number;
}

interface Read {
  table: string;
  // The dropped index the read is for.
  dropped: DroppedIndex;
  // What a reader of a failure sees.
  label: string;
  sql: string;
  parameterTypes: Array<string>;
}

// A read #12209 names, as the app sends it.
interface NamedRead {
  label: string;
  table: string;
  sql: string;
  // The column the indexes it reads lead with.
  leadsWith: string;
}

// A read run: its plan, the pages it read (each buffer it touched) and the rows it found.
interface Run {
  plan: Plan;
  pages: number;
  rows: number;
}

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

function summaryOf(plan: JSONObject): Plan {
  const nodes: Array<JSONObject> = nodesOf(plan);

  return {
    indexes: nodes
      .filter((node: JSONObject): boolean => {
        return typeof node["Index Name"] === "string";
      })
      .map((node: JSONObject): string => {
        return node["Index Name"] as string;
      }),
    readsWholeTable: nodes.some((node: JSONObject): boolean => {
      return node["Node Type"] === "Seq Scan";
    }),
    sorts: nodes.some((node: JSONObject): boolean => {
      return node["Node Type"] === "Sort";
    }),
    cost: plan["Total Cost"] as number,
  };
}

function quoted(column: string): string {
  return `"${column}"`;
}

// The statements a migration hands OnlineDdl (up) or runs (down), unrun.
async function statementsOf(
  run: (runner: QueryRunner) => Promise<void>,
): Promise<Array<string>> {
  const statements: Array<string> = [];

  jest.spyOn(OnlineDdl, "dropIndex").mockImplementation((async (
    _runner: QueryRunner,
    statement: string,
  ) => {
    statements.push(statement);
  }) as never);

  try {
    await run({
      isTransactionActive: true,
      query: (sql: string): Promise<undefined> => {
        statements.push(sql);
        return Promise.resolve(undefined);
      },
    } as unknown as QueryRunner);
  } finally {
    jest.restoreAllMocks();
  }

  return statements;
}

describePostgres(
  "the indexes #12209 drops go, and every read they served keeps an index, on Postgres",
  () => {
    const schema: string = `redundant_index_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")}`;
    let database: DataSource;
    const dropped: Array<DroppedIndex> = [];
    let tables: Array<string> = [];
    const reads: Array<Read> = [];
    const before: Map<Read, Plan> = new Map();

    const query: (sql: string, parameters?: Array<unknown>) => Promise<any> = (
      sql: string,
      parameters?: Array<unknown>,
    ): Promise<any> => {
      return database.query(sql, parameters);
    };

    const copyOf: (table: string) => string = (table: string): string => {
      return `"${schema}"."${table}"`;
    };

    // Each read's plan, before and after: REDUNDANT_INDEX_TEST_PLANS_FILE keeps them.
    const shown: Array<string> = [];

    /*
     * The reads #12209 names: an incident's feed, newest first, a page at a
     * time; a timeline by its parent, project and range, as uptime and SLOs
     * read it, and its newest row; a status page's subscribers, a page at a
     * time. Parent 7 is in project 1 (SHAPED_ROWS).
     */
    const timelineReads: (table: string, parent: string) => Array<NamedRead> = (
      table: string,
      parent: string,
    ): Array<NamedRead> => {
      return [
        {
          label: `${table} by its ${parent}, project and range`,
          table,
          sql: `SELECT "_id", "startsAt", "endsAt" FROM ${copyOf(table)}
                 WHERE "${parent}" = md5('Parent-7')::uuid
                   AND "projectId" = md5('Project-1')::uuid
                   AND "startsAt" <= timestamp '2026-01-03'
                   AND ("endsAt" >= timestamp '2026-01-02' OR "endsAt" IS NULL)
                   AND "deletedAt" IS NULL
                 ORDER BY "startsAt" DESC`,
          leadsWith: parent,
        },
        {
          label: `${table}'s newest row of one ${parent} in its project`,
          table,
          sql: `SELECT "_id", "startsAt" FROM ${copyOf(table)}
                 WHERE "${parent}" = md5('Parent-7')::uuid
                   AND "projectId" = md5('Project-1')::uuid
                   AND "deletedAt" IS NULL
                 ORDER BY "startsAt" DESC LIMIT 1`,
          leadsWith: parent,
        },
      ];
    };

    const namedReads: Array<NamedRead> = [
      {
        label: "an incident's feed, newest first, a page at a time",
        table: "IncidentFeed",
        sql: `SELECT "_id", "feedInfoInMarkdown", "postedAt" FROM ${copyOf("IncidentFeed")}
               WHERE "incidentId" = md5('Incident-7')::uuid
                 AND "projectId" = md5('Project-1')::uuid
                 AND "deletedAt" IS NULL
               ORDER BY "postedAt" DESC LIMIT 10 OFFSET 0`,
        leadsWith: "incidentId",
      },
      ...timelineReads("MonitorStatusTimeline", "monitorId"),
      ...timelineReads("IncidentStateTimeline", "incidentId"),
      ...timelineReads("NetworkSiteStatusTimeline", "siteId"),
      {
        label: "a status page's subscribers, a page at a time",
        table: "StatusPageSubscriber",
        sql: `SELECT "_id", "subscriberEmail", "subscriberPhone" FROM ${copyOf("StatusPageSubscriber")}
               WHERE "statusPageId" = md5('StatusPage-7')::uuid
                 AND "projectId" = md5('Project-1')::uuid
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC LIMIT 100`,
        leadsWith: "statusPageId",
      },
    ];
    const namedBefore: Map<string, Run> = new Map();

    // The valid indexes of a table: the copy's, or public's.
    const indexNames: (of: string) => Promise<Array<string>> = async (
      of: string,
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

    /*
     * The copy's indexes, each with its key columns in order: an expression
     * holds null in its place, and a partial index is counted too, since the
     * planner reads one only for a statement its predicate holds for.
     */
    const keyColumnsOfIndexes: (
      table: string,
    ) => Promise<Map<string, Array<string>>> = async (
      table: string,
    ): Promise<Map<string, Array<string>>> => {
      const rows: Array<{ name: string; columns: Array<string> }> = await query(
        `SELECT ic.relname AS name,
                  ARRAY(SELECT a.attname::text
                          FROM unnest((i.indkey::int2[])[0:i.indnkeyatts - 1]) WITH ORDINALITY AS k(attnum, ord)
                          LEFT JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.attnum
                         ORDER BY k.ord) AS columns
             FROM pg_index i
             JOIN pg_class ic ON ic.oid = i.indexrelid
            WHERE i.indrelid = $1::regclass AND i.indisvalid`,
        [copyOf(table)],
      );

      return new Map(
        rows.map(
          (row: {
            name: string;
            columns: Array<string>;
          }): [string, Array<string>] => {
            return [row.name, row.columns];
          },
        ),
      );
    };

    // A read planned generic, as the database plans a statement it runs often.
    const planOf: (read: Read) => Promise<Plan> = async (
      read: Read,
    ): Promise<Plan> => {
      await query("SET plan_cache_mode = force_generic_plan");
      await query(
        `PREPARE redundant_index_read(${read.parameterTypes.join(", ")}) AS ${read.sql}`,
      );

      try {
        const values: string = read.parameterTypes
          .map((type: string): string => {
            return type === "uuid"
              ? `'00000000-0000-0000-0000-000000000000'`
              : type.startsWith("timestamp")
                ? `'2026-01-01'`
                : `'any'`;
          })
          .join(", ");
        const rows: Array<{ "QUERY PLAN": Array<{ Plan: JSONObject }> }> =
          await query(
            `EXPLAIN (FORMAT JSON) EXECUTE redundant_index_read(${values})`,
          );

        return summaryOf(rows[0]!["QUERY PLAN"][0]!.Plan);
      } finally {
        await query("DEALLOCATE redundant_index_read");
        await query("SET plan_cache_mode = auto");
      }
    };

    /*
     * A read run, as the app runs it: what it read, not what the planner
     * estimated. Its estimate for a timeline's triple counts the project as
     * if it narrowed the parent's rows - it never does: a parent is in one
     * project - so it thinks the triple reads half the rows it reads.
     */
    const runOf: (sql: string) => Promise<Run> = async (
      sql: string,
    ): Promise<Run> => {
      const rows: Array<{ "QUERY PLAN": Array<{ Plan: JSONObject }> }> =
        await query(`EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) ${sql}`);
      const top: JSONObject = rows[0]!["QUERY PLAN"][0]!.Plan;

      return {
        plan: summaryOf(top),
        pages:
          (top["Shared Hit Blocks"] as number) +
          (top["Shared Read Blocks"] as number),
        rows: top["Actual Rows"] as number,
      };
    };

    const runMigrations: () => Promise<void> = async (): Promise<void> => {
      const runner: QueryRunner = database.createQueryRunner();
      const dropIndex: typeof OnlineDdl.dropIndex =
        OnlineDdl.dropIndex.bind(OnlineDdl);

      // Their DROP INDEX statements name public's indexes: the copies' instead.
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

        for (const migration of MIGRATIONS) {
          await migration.up(runner);
        }
      } finally {
        await runner.release();
      }
    };

    // The migrations run once, by whichever test needs them first.
    let migrated: Promise<void> | null = null;
    const migrateOnce: () => Promise<void> = (): Promise<void> => {
      migrated = migrated || runMigrations();
      return migrated;
    };

    beforeAll(async () => {
      // What the three drop, as their down() builds each again.
      for (const migration of MIGRATIONS) {
        const builds: Array<string> = await statementsOf(
          (runner: QueryRunner) => {
            return migration.down(runner);
          },
        );

        for (const statement of builds) {
          const match: RegExpExecArray | null = CREATE_INDEX.exec(statement);

          if (!match) {
            throw new Error(`${migration.name}'s down() runs ${statement}`);
          }

          dropped.push({
            migration: migration.name!,
            unique: Boolean(match[1]),
            name: match[2]!,
            table: match[3]!,
            columns: match[4]!.split(",").map((column: string): string => {
              return column.trim().replace(/^"|"$/g, "");
            }),
            statement: statement.trim(),
          });
        }
      }

      tables = Array.from(
        new Set(
          dropped.map((index: DroppedIndex): string => {
            return index.table;
          }),
        ),
      ).sort();

      database = new DataSource({
        type: "postgres",
        host: process.env["REDUNDANT_INDEX_TEST_DATABASE_HOST"] || "localhost",
        port: Number(
          process.env["REDUNDANT_INDEX_TEST_DATABASE_PORT"] ||
            process.env["DATABASE_PORT"] ||
            5432,
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["REDUNDANT_INDEX_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema,
        synchronize: false,
        // One connection, its search_path on the copies.
        extra: { options: `-c search_path=${schema}`, max: 1 },
      });
      await database.initialize();
      await query(`CREATE SCHEMA "${schema}"`);

      for (const table of tables) {
        await copyTable(table);
      }

      for (const table of tables) {
        for (const index of dropped.filter((candidate: DroppedIndex) => {
          return candidate.table === table;
        })) {
          reads.push(...(await readsServedBy(index)));
        }
      }

      for (const read of reads) {
        before.set(read, await planOf(read));
      }

      for (const read of namedReads) {
        namedBefore.set(read.label, await runOf(read.sql));
      }
      // Copying, filling and planning some 300 tables outlasts any default.
    }, 1_800_000);

    // A table's columns (no defaults, no checks), synthetic rows, then public's indexes and the dropped ones.
    async function copyTable(table: string): Promise<void> {
      const copy: string = copyOf(table);

      await query(`CREATE TABLE ${copy} (LIKE public."${table}")`);

      // A fixture fills only what the reads touch.
      const required: Array<{ column_name: string }> = await query(
        `SELECT column_name FROM information_schema.columns
          WHERE table_schema = $1 AND table_name = $2
            AND is_nullable = 'NO' AND column_name <> '_id'`,
        [schema, table],
      );

      if (required.length > 0) {
        await query(
          `ALTER TABLE ${copy} ${required
            .map((column: { column_name: string }): string => {
              return `ALTER COLUMN "${column.column_name}" DROP NOT NULL`;
            })
            .join(", ")}`,
        );
      }

      const filled: Map<string, string> = await valuesFor(table);
      const columns: Array<string> = ["_id", ...filled.keys()];

      await query(
        `INSERT INTO ${copy} (${columns.map(quoted).join(", ")})
         SELECT md5('${table}-' || n)::uuid, ${Array.from(filled.values()).join(", ")}
           FROM generate_series(0, ${ROWS - 1}) AS n`,
      );

      // public's indexes, under their own names: the plans name them.
      const definitions: Array<{ definition: string }> = await query(
        `SELECT pg_get_indexdef(indexrelid) AS definition
           FROM pg_index WHERE indrelid = $1::regclass`,
        [`public."${table}"`],
      );

      for (const { definition } of definitions) {
        if (!ON_TABLE.test(definition)) {
          throw new Error(`Cannot copy an index of ${table}: ${definition}`);
        }

        await query(definition.replace(ON_TABLE, ` ON ${copy} USING `));
      }

      // The dropped ones, as main had them: down()'s statements, on the copy.
      for (const index of dropped.filter((candidate: DroppedIndex) => {
        return candidate.table === table;
      })) {
        await query(
          `${index.statement.replace(` ON "${table}" `, ` ON ${copy} `)}`,
        );
      }

      await query(`ANALYZE ${copy}`);
    }

    // The value of each column the reads touch, for row n of generate_series.
    async function valuesFor(table: string): Promise<Map<string, string>> {
      const values: Map<string, string> = new Map();
      const types: Map<string, string> = new Map(
        (
          await query(
            `SELECT a.attname AS name, format_type(a.atttypid, a.atttypmod) AS type
               FROM pg_attribute a
              WHERE a.attrelid = $1::regclass AND a.attnum > 0 AND NOT a.attisdropped`,
            [copyOf(table)],
          )
        ).map((row: { name: string; type: string }): [string, string] => {
          return [row.name, row.type];
        }),
      );

      // Columns a unique index of public holds alone: one row to a value.
      const uniqueAlone: Set<string> = new Set(
        (
          await query(
            `SELECT a.attname AS name
               FROM pg_index i
               JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = i.indkey[0]
              WHERE i.indrelid = $1::regclass AND i.indisunique AND i.indnkeyatts = 1`,
            [`public."${table}"`],
          )
        ).map((row: { name: string }): string => {
          return row.name;
        }),
      );

      for (const index of dropped.filter((candidate: DroppedIndex) => {
        return candidate.table === table;
      })) {
        for (const column of index.columns) {
          const type: string | undefined = types.get(column);
          const distinct: boolean = index.unique || uniqueAlone.has(column);
          const n: string = distinct ? "n" : `(n / ${ROWS_PER_VALUE})`;

          if (type === "uuid") {
            values.set(column, `md5('${table}.${column}-' || ${n})::uuid`);
          } else if (type?.startsWith("character varying") || type === "text") {
            values.set(column, `'${column}-' || ${n}`);
          } else if (type?.startsWith("timestamp")) {
            values.set(
              column,
              `timestamp '2026-01-01' + n * interval '1 minute'`,
            );
          } else {
            throw new Error(
              `No synthetic value for ${table}.${column} of type ${type}`,
            );
          }
        }
      }

      // The reads #12209 names, on rows shaped like the app's.
      for (const [column, value] of Object.entries(SHAPED_ROWS[table] || {})) {
        values.set(column, value);
      }

      return values;
    }

    // The read a dropped index served, and the database's own statements on its column's foreign keys.
    async function readsServedBy(index: DroppedIndex): Promise<Array<Read>> {
      const copy: string = copyOf(index.table);
      const types: Array<string> = [];

      for (const column of index.columns) {
        types.push(
          (
            await query(
              `SELECT format_type(atttypid, atttypmod) AS type FROM pg_attribute
                WHERE attrelid = $1::regclass AND attname = $2`,
              [copy, column],
            )
          )[0].type,
        );
      }

      const where: string = index.columns
        .map((column: string, position: number): string => {
          return `"${column}" = $${position + 1}`;
        })
        .join(" AND ");
      const found: Array<Read> = [
        {
          table: index.table,
          dropped: index,
          label: `${index.table} by (${index.columns.join(", ")})`,
          sql: `SELECT * FROM ${copy} WHERE ${where}`,
          parameterTypes: types,
        },
      ];

      if (index.columns.length !== 1) {
        return found;
      }

      // ON DELETE of the row the column points at, as the database runs it (RI_FKey_*).
      const keys: Array<{ action: string }> = await query(
        `SELECT c.confdeltype AS action
           FROM pg_constraint c
           JOIN pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = c.conkey[1]
          WHERE c.conrelid = $1::regclass AND c.contype = 'f'
            AND array_length(c.conkey, 1) = 1 AND a.attname = $2`,
        [`public."${index.table}"`, index.columns[0]],
      );

      for (const key of keys) {
        const column: string = quoted(index.columns[0]!);
        const statement: string =
          key.action === "c"
            ? `DELETE FROM ONLY ${copy} WHERE $1 OPERATOR(pg_catalog.=) ${column}`
            : key.action === "n"
              ? `UPDATE ONLY ${copy} SET ${column} = NULL WHERE $1 OPERATOR(pg_catalog.=) ${column}`
              : `SELECT 1 FROM ONLY ${copy} x WHERE ${column} OPERATOR(pg_catalog.=) $1 FOR KEY SHARE OF x`;

        found.push({
          table: index.table,
          dropped: index,
          label: `${index.table}'s ${index.columns[0]} foreign key, ON DELETE ${
            key.action === "c"
              ? "CASCADE"
              : key.action === "n"
                ? "SET NULL"
                : "checked"
          }`,
          sql: statement,
          parameterTypes: types,
        });
      }

      return found;
    }

    afterAll(async () => {
      if (process.env["REDUNDANT_INDEX_TEST_PLANS_FILE"]) {
        fs.writeFileSync(
          process.env["REDUNDANT_INDEX_TEST_PLANS_FILE"],
          `${shown.join("\n")}\n`,
        );
      }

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

    test("the three migrations drop 334 indexes on the tables #12209 names", () => {
      expect(dropped).toHaveLength(334);
      expect(
        new Set(
          dropped.map((index: DroppedIndex): string => {
            return index.name;
          }),
        ).size,
      ).toBe(334);
      expect(tables).toEqual(
        expect.arrayContaining([
          "Incident",
          "IncidentFeed",
          "MonitorStatusTimeline",
          "IncidentStateTimeline",
          "NetworkSiteStatusTimeline",
          "StatusPageSubscriber",
          "TeamPermission",
          "UserSession",
        ]),
      );
    });

    test("before the migrations, as main had them, every read goes through an index", () => {
      expect(
        reads
          .filter((read: Read): boolean => {
            const plan: Plan = before.get(read)!;
            return plan.readsWholeTable || plan.indexes.length === 0;
          })
          .map((read: Read): string => {
            return read.label;
          }),
      ).toEqual([]);
    });

    test("the migrations drop each index online, on the copies, as they are, and leave public as it was", async () => {
      const publicBefore: Map<string, Array<string>> = new Map();

      for (const table of tables) {
        publicBefore.set(table, await indexNames(`public."${table}"`));
      }

      await migrateOnce();

      const left: Array<string> = [];

      for (const table of tables) {
        expect(await indexNames(`public."${table}"`)).toEqual(
          publicBefore.get(table),
        );

        const names: Array<string> = await indexNames(copyOf(table));

        for (const index of dropped.filter((candidate: DroppedIndex) => {
          return candidate.table === table;
        })) {
          if (names.includes(index.name)) {
            left.push(`${table}.${index.name}`);
          }
        }
      }

      expect(left).toEqual([]);
    });

    test("after, each read goes through an index that leads with the dropped index's columns, never the whole table, at about the cost", async () => {
      const worse: Array<JSONObject> = [];
      let planned: number = 0;

      await migrateOnce();

      for (const read of reads) {
        const after: Plan = await planOf(read);
        const was: Plan = before.get(read)!;
        const leading: Map<string, Array<string>> = await keyColumnsOfIndexes(
          read.table,
        );
        // The triples' reads lead with the parent alone: (parent, "startsAt") serves them.
        const columns: Array<string> = isTriple(read.dropped)
          ? read.dropped.columns.slice(0, 1)
          : read.dropped.columns;
        const servedBy: Array<string> = after.indexes.filter(
          (name: string): boolean => {
            const key: Array<string> | undefined = leading.get(name);
            return Boolean(
              key &&
                columns.every((column: string, position: number): boolean => {
                  return key[position] === column;
                }),
            );
          },
        );

        shown.push(
          `${read.label}: ${was.indexes.join(" + ") || "the whole table"} (${was.cost}) -> ${after.indexes.join(" + ") || "the whole table"} (${after.cost})`,
        );
        planned++;

        if (
          after.readsWholeTable ||
          servedBy.length === 0 ||
          after.indexes.includes(read.dropped.name) ||
          after.cost > was.cost * COST_ALLOWANCE + 1
        ) {
          worse.push({
            read: read.label,
            before: was as unknown as JSONObject,
            after: after as unknown as JSONObject,
          });
        }
      }

      // Every read, before and after: the plans #12209's comment shows.
      expect(planned).toBe(reads.length);
      expect(worse).toEqual([]);
    });

    test.each(namedReads)(
      "$label: after, through an index that leads with $leadsWith, the same rows from as many pages, sorted only if it was",
      async (read: NamedRead) => {
        await migrateOnce();

        const was: Run = namedBefore.get(read.label)!;
        const after: Run = await runOf(read.sql);
        const leading: Map<string, Array<string>> = await keyColumnsOfIndexes(
          read.table,
        );
        const shownRun: (run: Run) => string = (run: Run): string => {
          return `${run.plan.indexes.join(" + ") || "the whole table"}${run.plan.sorts ? ", sorted" : ""}: ${run.rows} rows from ${run.pages} pages (est. ${run.plan.cost})`;
        };

        shown.push(`${read.label}: ${shownRun(was)} -> ${shownRun(after)}`);

        expect(after.plan.readsWholeTable).toBe(false);
        expect(after.plan.indexes.length).toBeGreaterThan(0);

        for (const name of after.plan.indexes) {
          expect({ name, leadsWith: leading.get(name)?.[0] }).toEqual({
            name,
            leadsWith: read.leadsWith,
          });
        }

        if (!was.plan.sorts) {
          // Read in the order asked for before: so it is after.
          expect(after.plan.sorts).toBe(false);
        }

        expect(after.rows).toBe(was.rows);
        expect(after.pages).toBeLessThanOrEqual(was.pages + PAGE_ALLOWANCE);
      },
    );
  },
);
