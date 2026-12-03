import Entities from "../../../../Models/DatabaseModels/Index";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import TelemetryIngestionKey from "../../../../Models/DatabaseModels/TelemetryIngestionKey";
import OnlineDdl from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { DropIndexesOnMarkdownAndCiphertext1809188830000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188830000-DropIndexesOnMarkdownAndCiphertext";
import QueryHelper from "../../../../Server/Types/Database/QueryHelper";
import logger from "../../../../Server/Utils/Logger";
import { getNotEncryptedSql } from "../../../../Types/Database/EncryptedValue";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import crypto from "crypto";
import {
  DataSource,
  DefaultNamingStrategy,
  ObjectLiteral,
  QueryRunner,
  Repository,
} from "typeorm";

/*
 * TEXT OF ANY LENGTH IS WRITTEN, AND A KEY STORED AS WRITTEN IS STILL FOUND
 * THROUGH AN INDEX, ON POSTGRES (#12210).
 *
 * DropIndexesOnMarkdownAndCiphertext drops the B-trees on eight Markdown
 * columns and on two encrypted keys nothing reads by their value, and makes
 * the indexes of four presented keys partial: they hold only the keys stored
 * as written, before their column was encrypted, which
 * DatabaseService.findOneByPresentedKey finds by their value while one may
 * be stored so. On copies of the tables it touches - public's columns and
 * indexes, with the indexes it drops built again by its own down() - before
 * and after it runs:
 *
 *   - a root cause, note template, postmortem template and status page
 *     description of 20 KB that does not compress is refused before
 *     (SQLSTATE 54000: too large for an index row) and written whole after;
 *   - the lookup of a key stored as written, as TypeORM writes it from
 *     QueryHelper.equalsStoredAsWritten, reads the partial index after,
 *     planned for its value or generic, and finds the key and no ciphertext;
 *     the same lookup without the predicate could not use it;
 *   - the partial index holds the keys stored as written and nothing else -
 *     no ciphertext, no empty key - and nothing once each is protected.
 *
 * Opt in with RUN_POSTGRES_TEXT_AND_CIPHERTEXT_INDEX_TESTS=true against a
 * Postgres migrated to the current head, e.g.
 *
 *   RUN_POSTGRES_TEXT_AND_CIPHERTEXT_INDEX_TESTS=true \
 *   TEXT_AND_CIPHERTEXT_INDEX_TEST_DATABASE_HOST=127.0.0.1 \
 *   TEXT_AND_CIPHERTEXT_INDEX_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Infrastructure/Postgres/IndexesOnMarkdownAndCiphertextPostgres.test.ts
 *
 * CI runs it in .github/workflows/postgres-schema-drift.yaml. Only the
 * tables' columns and indexes are copied from public, into a uniquely named
 * schema that is dropped afterwards; every row is synthetic.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_TEXT_AND_CIPHERTEXT_INDEX_TESTS"] === "true"
    ? describe
    : describe.skip;

const MIGRATION: DropIndexesOnMarkdownAndCiphertext1809188830000 =
  new DropIndexesOnMarkdownAndCiphertext1809188830000();

// The Markdown columns whose index went, each written 20 KB long.
const MARKDOWN_COLUMNS: ReadonlyArray<[string, string]> = [
  ["AlertStateTimeline", "rootCause"],
  ["AlertEpisodeStateTimeline", "rootCause"],
  ["IncidentEpisodeStateTimeline", "rootCause"],
  ["AlertNoteTemplate", "note"],
  ["IncidentNoteTemplate", "note"],
  ["ScheduledMaintenanceNoteTemplate", "note"],
  ["IncidentPostmortemTemplate", "postmortemNote"],
  ["StatusPage", "overviewPageDescription"],
];

// The presented keys found by their value while stored as written, with their models.
const KEYS_LOOKED_UP_AS_WRITTEN: ReadonlyArray<{
  table: string;
  column: string;
  model: new () => ObjectLiteral;
}> = [
  { table: "Monitor", column: "serverMonitorSecretKey", model: Monitor },
  { table: "Monitor", column: "incomingRequestSecretKey", model: Monitor },
  { table: "Monitor", column: "incomingEmailSecretKey", model: Monitor },
  {
    table: "TelemetryIngestionKey",
    column: "secretKey",
    model: TelemetryIngestionKey,
  },
];

// Rows in each key table: one in ROWS_PER_KEY_AS_WRITTEN with its key as written.
const ROWS: number = 6000;
const ROWS_PER_KEY_AS_WRITTEN: number = 20;

/*
 * 20 KB of Markdown that does not compress (base64 of random bytes): the
 * B-tree entry Postgres would write for it is as long as the text.
 */
const LONG_MARKDOWN: string = `## What happened\n\n${crypto
  .randomBytes(15_000)
  .toString("base64")}`;

const NAMING: DefaultNamingStrategy = new DefaultNamingStrategy();

// pg_get_indexdef's " ON <table> USING ", to point at the copy.
const ON_TABLE: RegExp = / ON (?:public\.)?"?\w+"? USING /;

// The generator's statements, as the migration hands them to OnlineDdl.
const CREATE_INDEX: RegExp = /^CREATE INDEX "(\w+)" ON "(\w+)" \("(\w+)"\)/;
const DROP_INDEX: RegExp = /^DROP INDEX "public"\."(\w+)"$/;

interface Plan {
  indexes: Array<string>;
  readsWholeTable: boolean;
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
  };
}

// The statements the migration hands OnlineDdl, unrun: builds and drops, in order.
async function statementsOf(
  run: (runner: QueryRunner) => Promise<void>,
): Promise<Array<string>> {
  const statements: Array<string> = [];
  const spies: Array<{ mockRestore: () => void }> = [];

  for (const step of ["createIndex", "dropIndex"] as const) {
    spies.push(
      jest.spyOn(OnlineDdl, step).mockImplementation((async (
        _runner: QueryRunner,
        statement: string,
      ) => {
        statements.push(statement);
      }) as never),
    );
  }

  try {
    await run({} as QueryRunner);
  } finally {
    for (const spy of spies) {
      spy.mockRestore();
    }
  }

  return statements;
}

describePostgres(
  "text of any length is written, and a key stored as written is still found through an index, on Postgres (#12210)",
  () => {
    const schema: string = `text_index_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")}`;
    let database: DataSource;
    // The indexes up() builds (the partial ones) and drops, by table and column.
    const built: Map<string, string> = new Map();
    const droppedNames: Set<string> = new Set();
    let tables: Array<string> = [];
    // A key stored as written in each key table, and a ciphertext stored there.
    const keyAsWritten: Map<string, string> = new Map();
    const ciphertext: Map<string, string> = new Map();

    const query: (sql: string, parameters?: Array<unknown>) => Promise<any> = (
      sql: string,
      parameters?: Array<unknown>,
    ): Promise<any> => {
      return database.query(sql, parameters);
    };

    const copyOf: (table: string) => string = (table: string): string => {
      return `"${schema}"."${table}"`;
    };

    const keyName: (table: string, column: string) => string = (
      table: string,
      column: string,
    ): string => {
      return `${table}.${column}`;
    };

    // Runs a migration step on the copies: its statements name public's indexes.
    const runOnCopies: (
      step: (runner: QueryRunner) => Promise<void>,
    ) => Promise<void> = async (
      step: (runner: QueryRunner) => Promise<void>,
    ): Promise<void> => {
      const runner: QueryRunner = database.createQueryRunner();
      const dropIndex: typeof OnlineDdl.dropIndex =
        OnlineDdl.dropIndex.bind(OnlineDdl);

      const spy: { mockRestore: () => void } = jest
        .spyOn(OnlineDdl, "dropIndex")
        .mockImplementation(((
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
        // CREATE INDEX "IDX_..." ON "Monitor": the copy, first on the search path.
        await step(runner);
      } finally {
        spy.mockRestore();
        await runner.release();
      }
    };

    // The migration runs once, by whichever test needs it first.
    let migrated: Promise<void> | null = null;
    const migrateOnce: () => Promise<void> = (): Promise<void> => {
      migrated =
        migrated ||
        runOnCopies((runner: QueryRunner) => {
          return MIGRATION.up(runner);
        });
      return migrated;
    };

    // The copy's valid indexes, by name.
    const indexNamesOf: (table: string) => Promise<Array<string>> = async (
      table: string,
    ): Promise<Array<string>> => {
      return (
        await query(
          `SELECT ic.relname AS name FROM pg_index i
             JOIN pg_class ic ON ic.oid = i.indexrelid
            WHERE i.indrelid = $1::regclass AND i.indisvalid
            ORDER BY 1`,
          [copyOf(table)],
        )
      ).map((row: { name: string }): string => {
        return row.name;
      });
    };

    // A 20 KB Markdown value written into a copy: the error code it fails with, or null.
    const writeLongMarkdown: (
      table: string,
      column: string,
    ) => Promise<string | null> = async (
      table: string,
      column: string,
    ): Promise<string | null> => {
      try {
        await query(
          `INSERT INTO ${copyOf(table)} ("_id", "${column}") VALUES ($1, $2)`,
          [ObjectID.generate().toString(), LONG_MARKDOWN],
        );
        return null;
      } catch (error) {
        return (
          (error as { driverError?: { code?: string } }).driverError?.code ||
          (error as { code?: string }).code ||
          "unknown"
        );
      }
    };

    // The lookup of a key stored as written, as TypeORM writes it for the copy.
    const lookupAsWritten: (
      model: new () => ObjectLiteral,
      column: string,
      value: string,
    ) => [string, Array<unknown>] = (
      model: new () => ObjectLiteral,
      column: string,
      value: string,
    ): [string, Array<unknown>] => {
      const repository: Repository<ObjectLiteral> =
        database.getRepository(model);

      return repository
        .createQueryBuilder()
        .setFindOptions({
          where: { [column]: QueryHelper.equalsStoredAsWritten(value) },
          select: { _id: true },
          take: 1,
        })
        .getQueryAndParameters() as [string, Array<unknown>];
    };

    const planOf: (
      sql: string,
      parameters: Array<unknown>,
    ) => Promise<Plan> = async (
      sql: string,
      parameters: Array<unknown>,
    ): Promise<Plan> => {
      const rows: Array<{ "QUERY PLAN": Array<{ Plan: JSONObject }> }> =
        await query(`EXPLAIN (FORMAT JSON) ${sql}`, parameters);

      return summaryOf(rows[0]!["QUERY PLAN"][0]!.Plan);
    };

    // A statement planned generic, as the database plans one it runs often.
    const genericPlanOf: (
      sql: string,
      parameterCount: number,
    ) => Promise<Plan> = async (
      sql: string,
      parameterCount: number,
    ): Promise<Plan> => {
      const types: string = Array.from({ length: parameterCount }, () => {
        return "text";
      }).join(", ");

      await query("SET plan_cache_mode = force_generic_plan");
      await query(`PREPARE text_index_lookup(${types}) AS ${sql}`);

      try {
        const values: string = Array.from({ length: parameterCount }, () => {
          return "'any'";
        }).join(", ");
        const rows: Array<{ "QUERY PLAN": Array<{ Plan: JSONObject }> }> =
          await query(
            `EXPLAIN (FORMAT JSON) EXECUTE text_index_lookup(${values})`,
          );

        return summaryOf(rows[0]!["QUERY PLAN"][0]!.Plan);
      } finally {
        await query("DEALLOCATE text_index_lookup");
        await query("SET plan_cache_mode = auto");
      }
    };

    // The entries an index holds, as its last build or vacuum counted them.
    const entriesOf: (index: string) => Promise<number> = async (
      index: string,
    ): Promise<number> => {
      const rows: Array<{ entries: number }> = await query(
        `SELECT c.reltuples::int AS entries FROM pg_class c
           JOIN pg_namespace n ON n.oid = c.relnamespace
          WHERE n.nspname = $1 AND c.relname = $2`,
        [schema, index],
      );

      return rows[0]!.entries;
    };

    beforeAll(async () => {
      for (const silenced of ["debug", "info", "warn"] as const) {
        jest.spyOn(logger, silenced).mockImplementation((): void => {
          return undefined;
        });
      }

      const up: Array<string> = await statementsOf((runner: QueryRunner) => {
        return MIGRATION.up(runner);
      });

      for (const statement of up) {
        const build: RegExpExecArray | null = CREATE_INDEX.exec(statement);
        const drop: RegExpExecArray | null = DROP_INDEX.exec(statement);

        if (build) {
          built.set(keyName(build[2]!, build[3]!), build[1]!);
        } else if (drop) {
          droppedNames.add(drop[1]!);
        } else {
          throw new Error(`${MIGRATION.name}'s up() runs ${statement}`);
        }
      }

      database = new DataSource({
        type: "postgres",
        host:
          process.env["TEXT_AND_CIPHERTEXT_INDEX_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["TEXT_AND_CIPHERTEXT_INDEX_TEST_DATABASE_PORT"] ||
            process.env["DATABASE_PORT"] ||
            5432,
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["TEXT_AND_CIPHERTEXT_INDEX_TEST_DATABASE_NAME"] ||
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

      tables = Array.from(
        new Set([
          ...MARKDOWN_COLUMNS.map(([table]: [string, string]): string => {
            return table;
          }),
          ...KEYS_LOOKED_UP_AS_WRITTEN.map((key: { table: string }): string => {
            return key.table;
          }),
          "IoTDeviceCredential",
        ]),
      ).sort();

      const migrationsIndexes: Set<string> = new Set([
        ...droppedNames,
        ...built.values(),
      ]);

      for (const table of tables) {
        await copyTable(table, migrationsIndexes);
      }

      await fillKeyTables();

      // The indexes before: down() builds the dropped ones again, and drops the partial ones.
      await runOnCopies((runner: QueryRunner) => {
        return MIGRATION.down(runner);
      });

      for (const table of tables) {
        await query(`ANALYZE ${copyOf(table)}`);
      }
      // Copying, filling and indexing a dozen tables outlasts the default.
    }, 600_000);

    afterAll(async () => {
      jest.restoreAllMocks();

      if (database?.isInitialized) {
        await query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    // A table's columns (no defaults, no NOT NULL but its id), then public's indexes but the migration's.
    async function copyTable(
      table: string,
      migrationsIndexes: Set<string>,
    ): Promise<void> {
      const copy: string = copyOf(table);

      await query(`CREATE TABLE ${copy} (LIKE public."${table}")`);

      // A fixture fills only what the test reads.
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

      const indexes: Array<{ name: string; definition: string }> = await query(
        `SELECT ic.relname AS name, pg_get_indexdef(i.indexrelid) AS definition
             FROM pg_index i
             JOIN pg_class ic ON ic.oid = i.indexrelid
            WHERE i.indrelid = $1::regclass AND i.indisvalid`,
        [`public."${table}"`],
      );

      for (const index of indexes) {
        if (migrationsIndexes.has(index.name)) {
          continue;
        }

        if (!ON_TABLE.test(index.definition)) {
          throw new Error(
            `Cannot copy an index of ${table}: ${index.definition}`,
          );
        }

        // Under its own name, in the copy's schema: an index lives beside its table.
        await query(index.definition.replace(ON_TABLE, ` ON ${copy} USING `));
      }
    }

    /*
     * Monitors and ingestion keys, as on a server part way through the
     * upgrade that protects their keys: a few keys still stored as written,
     * the rest ciphertext, and most monitors with no key of a kind they are
     * not.
     */
    async function fillKeyTables(): Promise<void> {
      for (const table of ["Monitor", "TelemetryIngestionKey"]) {
        const columns: Array<string> = KEYS_LOOKED_UP_AS_WRITTEN.filter(
          (key: { table: string }): boolean => {
            return key.table === table;
          },
        ).map((key: { column: string }): string => {
          return key.column;
        });

        await query(
          `INSERT INTO ${copyOf(table)} ("_id", ${columns
            .map((column: string): string => {
              return `"${column}"`;
            })
            .join(", ")})
           SELECT md5('${table}-' || n)::uuid, ${columns
             .map((column: string, position: number): string => {
               // Each kind of key in a share of the rows; the others hold none.
               return `CASE
                 WHEN n % ${columns.length} <> ${position} THEN NULL
                 WHEN n % ${ROWS_PER_KEY_AS_WRITTEN * columns.length} = ${position} THEN md5('Key-${column}-' || n)::uuid::text
                 ELSE 'U2FsdGVkX1' || md5('Salt-' || n) || md5('Cipher-${column}-' || n)
               END`;
             })
             .join(", ")}
             FROM generate_series(1, ${ROWS}) AS n`,
        );

        for (const column of columns) {
          const asWritten: Array<{ key: string }> = await query(
            `SELECT "${column}" AS key FROM ${copyOf(table)}
              WHERE ${getNotEncryptedSql(`"${column}"`)} ORDER BY "_id" LIMIT 1`,
          );
          const encrypted: Array<{ key: string }> = await query(
            `SELECT "${column}" AS key FROM ${copyOf(table)}
              WHERE "${column}" LIKE 'U2FsdGVkX1%' ORDER BY "_id" LIMIT 1`,
          );

          keyAsWritten.set(keyName(table, column), asWritten[0]!.key);
          ciphertext.set(keyName(table, column), encrypted[0]!.key);
        }
      }
    }

    test("before: a 20 KB Markdown value that does not compress is refused, too large for its column's index", async () => {
      for (const [table, column] of MARKDOWN_COLUMNS) {
        expect({
          table,
          column,
          error: await writeLongMarkdown(table, column),
        }).toEqual({ table, column, error: "54000" });
      }
    });

    test("before: each key's index holds an entry for every row - every ciphertext, every empty key", async () => {
      for (const { table, column } of KEYS_LOOKED_UP_AS_WRITTEN) {
        const full: string = NAMING.indexName(table, [column]);
        const rows: Array<{ count: number }> = await query(
          `SELECT count(*)::int AS count FROM ${copyOf(table)}`,
        );

        expect(droppedNames.has(full)).toBe(true);
        expect(await indexNamesOf(table)).toContain(full);
        expect({ index: full, entries: await entriesOf(full) }).toEqual({
          index: full,
          entries: rows[0]!.count,
        });
      }
    });

    test("migrates: the Markdown and unread ciphertext indexes go, and each key's index holds only the keys stored as written", async () => {
      await migrateOnce();

      for (const table of tables) {
        const names: Array<string> = await indexNamesOf(table);

        for (const name of droppedNames) {
          expect(names).not.toContain(name);
        }
      }

      for (const { table, column } of KEYS_LOOKED_UP_AS_WRITTEN) {
        const index: string = built.get(keyName(table, column))!;
        const asWritten: Array<{ count: number }> = await query(
          `SELECT count(*)::int AS count FROM ${copyOf(table)}
            WHERE ${getNotEncryptedSql(`"${column}"`)}`,
        );

        expect(await indexNamesOf(table)).toContain(index);
        expect(asWritten[0]!.count).toBeGreaterThan(0);
        expect({ index, entries: await entriesOf(index) }).toEqual({
          index,
          entries: asWritten[0]!.count,
        });
      }
    });

    test("after: the same 20 KB Markdown value is written, and reads back whole", async () => {
      await migrateOnce();

      for (const [table, column] of MARKDOWN_COLUMNS) {
        expect({
          table,
          column,
          error: await writeLongMarkdown(table, column),
        }).toEqual({ table, column, error: null });

        const rows: Array<{ length: number }> = await query(
          `SELECT max(length("${column}"))::int AS length FROM ${copyOf(table)}`,
        );
        expect(rows[0]!.length).toBe(LONG_MARKDOWN.length);
      }
    });

    test("after: the lookup of a key stored as written reads its partial index, planned for the key or generic, and finds the key", async () => {
      await migrateOnce();

      for (const { table, column, model } of KEYS_LOOKED_UP_AS_WRITTEN) {
        const index: string = built.get(keyName(table, column))!;
        const key: string = keyAsWritten.get(keyName(table, column))!;
        const [sql, parameters] = lookupAsWritten(model, column, key);

        expect(sql).toContain(getNotEncryptedSql(`"${table}"."${column}"`));

        const custom: Plan = await planOf(sql, parameters);
        const generic: Plan = await genericPlanOf(sql, parameters.length);

        expect({ table, column, custom, generic }).toEqual({
          table,
          column,
          custom: { indexes: [index], readsWholeTable: false },
          generic: { indexes: [index], readsWholeTable: false },
        });

        const found: Array<{ _id: string }> = await query(sql, parameters);
        expect(found).toHaveLength(1);
      }
    });

    test("after: a ciphertext is never found as written, though it is stored so", async () => {
      await migrateOnce();

      for (const { table, column, model } of KEYS_LOOKED_UP_AS_WRITTEN) {
        const stored: string = ciphertext.get(keyName(table, column))!;
        const [sql, parameters] = lookupAsWritten(model, column, stored);
        const plain: Array<{ count: number }> = await query(
          `SELECT count(*)::int AS count FROM ${copyOf(table)} WHERE "${column}" = $1`,
          [stored],
        );

        expect(plain[0]!.count).toBe(1);
        expect(await query(sql, parameters)).toEqual([]);
      }
    });

    test("after: the lookup by the key alone, without the predicate, cannot use the partial index", async () => {
      await migrateOnce();

      for (const { table, column } of KEYS_LOOKED_UP_AS_WRITTEN) {
        const index: string = built.get(keyName(table, column))!;
        const plan: Plan = await genericPlanOf(
          `SELECT "_id" FROM ${copyOf(table)} WHERE "${column}" = $1 LIMIT 1`,
          1,
        );

        expect(plan.indexes).not.toContain(index);
      }
    });

    test("after: once every key is protected, the partial indexes hold nothing", async () => {
      await migrateOnce();

      for (const { table, column } of KEYS_LOOKED_UP_AS_WRITTEN) {
        await query(
          `UPDATE ${copyOf(table)} SET "${column}" = 'U2FsdGVkX1' || md5("_id"::text)
            WHERE ${getNotEncryptedSql(`"${column}"`)}`,
        );
      }

      for (const table of ["Monitor", "TelemetryIngestionKey"]) {
        await query(`VACUUM ${copyOf(table)}`);
      }

      for (const { table, column } of KEYS_LOOKED_UP_AS_WRITTEN) {
        const index: string = built.get(keyName(table, column))!;

        expect({ index, entries: await entriesOf(index) }).toEqual({
          index,
          entries: 0,
        });
      }
    });
  },
);
