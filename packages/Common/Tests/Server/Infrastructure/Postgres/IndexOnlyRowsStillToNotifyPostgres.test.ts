import Entities from "../../../../Models/DatabaseModels/Index";
import OnlineDdl from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { IndexOnlyRowsStillToNotify1809188880000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188880000-IndexOnlyRowsStillToNotify";
import { IndexIncidentEpisodePublicNotesStillToTell1809189250000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189250000-IndexIncidentEpisodePublicNotesStillToTell";
import QueryHelper from "../../../../Server/Types/Database/QueryHelper";
import logger from "../../../../Server/Utils/Logger";
import LIMIT_MAX from "../../../../Types/Database/LimitMax";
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
import {
  DataSource,
  EntityMetadata,
  FindManyOptions,
  FindOptionsWhere,
  In,
  Not,
  ObjectLiteral,
  QueryRunner,
  SelectQueryBuilder,
} from "typeorm";

/*
 * A "NOTIFY ONCE" FLAG IS INDEXED BY THE ROWS STILL TO TELL OF ALONE, AND
 * THE JOB'S PAGE READS THEM IN ORDER, ON POSTGRES (#12215).
 *
 * IndexOnlyRowsStillToNotify replaces the full B-tree on each of 22 flags a
 * job reads - a state change's, a note's, an announcement's, a record's
 * creation, a member's addition - with ("createdAt", "_id") WHERE the flag
 * is false AND "deletedAt" IS NULL, and drops the full B-tree on the one
 * flag no job read then (an episode's public note's) for nothing. On copies of
 * the 23 tables - public's columns and indexes, with the full ones built
 * again by the migration's own down() - each holding rows told of long ago
 * and a backlog still to tell, before and after it runs:
 *
 *   - before, each flag's index holds an entry for every row, and the job's
 *     page sorts what it reads;
 *   - after, the page (OwnerNotificationBacklog.forEachToNotify's findBy, as
 *     TypeORM writes it, with the job's own query) is an Index Scan of the
 *     new index alone, in the job's order, with no Sort, and finds the same
 *     rows in the same order; so is a page that leaves rows out by id;
 *   - Alert's and Incident's "created" read (findCreatedNotificationsDue)
 *     reads the new index alone too;
 *   - so does the dispatcher's look, each minute, for whether a job has a
 *     row to tell of (OwnerNotificationDispatch, #12153: EXISTS of the job's
 *     read), on every table, with a backlog and with none;
 *   - the new index holds the backlog alone: under 1 MB on a table of
 *     NOTIFY_ONCE_INDEX_TEST_NOTIFIED_ROWS rows told of (a million by
 *     default), where the full one was many times that, and rows told of
 *     after it was built leave it at the next vacuum;
 *   - the flag no job read then is left with no index at all. (#12667's
 *     job reads it now, and a later migration builds its backlog index:
 *     not there when this one ran, so not copied.)
 *
 * Opt in with RUN_POSTGRES_NOTIFY_ONCE_INDEX_TESTS=true against a Postgres
 * migrated to the current head, e.g.
 *
 *   RUN_POSTGRES_NOTIFY_ONCE_INDEX_TESTS=true \
 *   NOTIFY_ONCE_INDEX_TEST_DATABASE_HOST=127.0.0.1 \
 *   NOTIFY_ONCE_INDEX_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Infrastructure/Postgres/IndexOnlyRowsStillToNotifyPostgres.test.ts
 *
 * CI runs it in .github/workflows/postgres-schema-drift.yaml. Only the
 * tables' columns and indexes are copied from public, into a uniquely named
 * schema that is dropped afterwards; every row is synthetic.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_NOTIFY_ONCE_INDEX_TESTS"] === "true"
    ? describe
    : describe.skip;

const MIGRATION: IndexOnlyRowsStillToNotify1809188880000 =
  new IndexOnlyRowsStillToNotify1809188880000();

// The table that grows most: the status changes of every monitor, kept for good (#12211).
const LARGEST_TABLE: string = "MonitorStatusTimeline";

// Rows told of in LARGEST_TABLE, and in each other table.
const NOTIFIED_ROWS: number = Number(
  process.env["NOTIFY_ONCE_INDEX_TEST_NOTIFIED_ROWS"] || 1_000_000,
);
const NOTIFIED_ROWS_PER_OTHER_TABLE: number = 20_000;

// Rows still to tell of: more than a page in LARGEST_TABLE, a few in the others.
const BACKLOG_OF_LARGEST_TABLE: number = 250;
const BACKLOG_PER_OTHER_TABLE: number = 30;

// Rows still to tell of that were deleted: never read, never indexed.
const DELETED_PER_TABLE: number = 10;

// OwnerNotificationBacklog's OWNER_NOTIFICATION_PAGE_SIZE.
const PAGE_SIZE: number = 100;

const ONE_MEGABYTE: number = 1024 * 1024;

// Rows told of after the new index was built, in LARGEST_TABLE.
const NOTIFIED_AFTER: number = 5000;

// pg_get_indexdef's " ON <table> USING ", to point at the copy.
const ON_TABLE: RegExp = / ON (?:public\.)?"?\w+"? USING /;

// The generator's statements, as the migration hands them to OnlineDdl.
const CREATE_BACKLOG_INDEX: RegExp =
  /^CREATE INDEX "(\w+)" ON "(\w+)" \("createdAt", "_id"\) WHERE "(\w+)" = false AND "deletedAt" IS NULL$/;
const DROP_INDEX: RegExp = /^DROP INDEX "public"\."(\w+)"$/;
const CREATE_FULL_INDEX: RegExp =
  /^CREATE INDEX "(\w+)" ON "(\w+)" \("(\w+)"\)$/;

/*
 * What a job reads as still to tell of besides its flag, as it pages through
 * it (OwnerNotificationBacklog.forEachToNotify's notYetNotified) and as it
 * tells the dispatcher (OwnerNotificationJobs.whenThereIsWork): a public
 * note's owners hear of it once it is published. Every row of these tables
 * is written published.
 */
const ALSO_READ: Record<string, Record<string, boolean>> = {
  IncidentPublicNote: { isPublished: true },
  ScheduledMaintenancePublicNote: { isPublished: true },
};

// A flag, its table, and the full index of it, which down() builds and up() drops.
interface FullIndex {
  table: string;
  column: string;
  full: string;
}

// A flag a job reads, and the index of its rows still to tell of, which up() builds.
interface Flag extends FullIndex {
  backlog: string;
}

// Rows of the table of the flag no job read then: none was ever told of.
const ROWS_OF_UNREAD_TABLE: number = 20_000;

interface Plan {
  // The index each index node reads, depth first.
  indexes: Array<string>;
  // The node types that read an index: "Index Scan", "Bitmap Index Scan"...
  indexReads: Array<string>;
  // A Sort or Incremental Sort anywhere in the plan.
  sorts: boolean;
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
  const indexNodes: Array<JSONObject> = nodes.filter(
    (node: JSONObject): boolean => {
      return typeof node["Index Name"] === "string";
    },
  );

  return {
    indexes: indexNodes.map((node: JSONObject): string => {
      return node["Index Name"] as string;
    }),
    indexReads: indexNodes.map((node: JSONObject): string => {
      return node["Node Type"] as string;
    }),
    sorts: nodes.some((node: JSONObject): boolean => {
      return (
        node["Node Type"] === "Sort" || node["Node Type"] === "Incremental Sort"
      );
    }),
    readsWholeTable: nodes.some((node: JSONObject): boolean => {
      return node["Node Type"] === "Seq Scan";
    }),
  };
}

// The statements a migration step runs, unrun: builds and drops, in order.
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
    await run({
      query: (sql: string): Promise<undefined> => {
        statements.push(sql.trim());
        return Promise.resolve(undefined);
      },
    } as unknown as QueryRunner);
  } finally {
    for (const spy of spies) {
      spy.mockRestore();
    }
  }

  return statements;
}

describePostgres(
  'a "notify once" flag is indexed by the rows still to tell of alone, and the job\'s page reads them in order, on Postgres (#12215)',
  () => {
    const schema: string = `notify_once_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")}`;
    let database: DataSource;
    let flags: Array<Flag> = [];
    // The flags no job read then: up() drops their full index and builds nothing.
    let unreadFlags: Array<FullIndex> = [];
    // The indexes up() drops.
    const droppedNames: Set<string> = new Set();
    // Each table's first page as the job read it before the migration: its ids, in order.
    const pageBefore: Map<string, Array<string>> = new Map();

    const query: (sql: string, parameters?: Array<unknown>) => Promise<any> = (
      sql: string,
      parameters?: Array<unknown>,
    ): Promise<any> => {
      return database.query(sql, parameters);
    };

    const copyOf: (table: string) => string = (table: string): string => {
      return `"${schema}"."${table}"`;
    };

    const flagOf: (table: string) => Flag = (table: string): Flag => {
      const flag: Flag | undefined = flags.find((candidate: Flag): boolean => {
        return candidate.table === table;
      });

      if (!flag) {
        throw new Error(`${MIGRATION.name} indexes no flag of ${table}`);
      }

      return flag;
    };

    const backlogOf: (table: string) => number = (table: string): number => {
      return table === LARGEST_TABLE
        ? BACKLOG_OF_LARGEST_TABLE
        : BACKLOG_PER_OTHER_TABLE;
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
      /*
       * No ANALYZE after: the build counted each new index's entries
       * exactly, where ANALYZE would estimate them from a sample.
       */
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

    // The copy's indexes that hold a column: as a key, or in their predicate.
    const indexesHolding: (
      table: string,
      column: string,
    ) => Promise<Array<string>> = async (
      table: string,
      column: string,
    ): Promise<Array<string>> => {
      return (
        await query(
          `SELECT ic.relname AS name FROM pg_index i
             JOIN pg_class ic ON ic.oid = i.indexrelid
            WHERE i.indrelid = $1::regclass
              AND pg_get_indexdef(i.indexrelid) LIKE $2
            ORDER BY 1`,
          [copyOf(table), `%"${column}"%`],
        )
      ).map((row: { name: string }): string => {
        return row.name;
      });
    };

    // The entries an index holds, as its last build or vacuum counted them, and its size.
    const sizeOf: (
      index: string,
    ) => Promise<{ entries: number; bytes: number }> = async (
      index: string,
    ): Promise<{ entries: number; bytes: number }> => {
      const rows: Array<{ entries: number; bytes: string }> = await query(
        `SELECT c.reltuples::int AS entries, pg_relation_size(c.oid) AS bytes
           FROM pg_class c
           JOIN pg_namespace n ON n.oid = c.relnamespace
          WHERE n.nspname = $1 AND c.relname = $2`,
        [schema, index],
      );

      return { entries: rows[0]!.entries, bytes: Number(rows[0]!.bytes) };
    };

    const metadataOf: (table: string) => EntityMetadata = (
      table: string,
    ): EntityMetadata => {
      const metadata: EntityMetadata | undefined =
        database.entityMetadatas.find((candidate: EntityMetadata): boolean => {
          return (
            candidate.tableName === table && candidate.tableType !== "junction"
          );
        });

      if (!metadata) {
        throw new Error(`No model is the table ${table}`);
      }

      return metadata;
    };

    // A read of a table's copy as TypeORM writes it for repository.find, and the alias of its ids.
    const findOf: (
      table: string,
      options: FindManyOptions<ObjectLiteral>,
    ) => { sql: string; parameters: Array<unknown>; idAlias: string } = (
      table: string,
      options: FindManyOptions<ObjectLiteral>,
    ): { sql: string; parameters: Array<unknown>; idAlias: string } => {
      const metadata: EntityMetadata = metadataOf(table);
      const builder: SelectQueryBuilder<ObjectLiteral> = database
        .getRepository<ObjectLiteral>(metadata.target)
        .createQueryBuilder()
        .setFindOptions(options);
      const [sql, parameters] = builder.getQueryAndParameters();

      return {
        sql,
        parameters,
        idAlias: `${builder.alias}__id`,
      };
    };

    // What the job reads as still to tell of: its flag false, and what else it asks.
    const stillToTellOf: (table: string) => FindOptionsWhere<ObjectLiteral> = (
      table: string,
    ): FindOptionsWhere<ObjectLiteral> => {
      return { [flagOf(table).column]: false, ...(ALSO_READ[table] || {}) };
    };

    /*
     * Alert's and Incident's "created" read, as getCreatedNotificationsDueQueries
     * writes it: the rows still to tell of that were created by `due`.
     */
    const createdDueOf: (
      table: string,
      due: Date,
    ) => FindOptionsWhere<ObjectLiteral> = (
      table: string,
      due: Date,
    ): FindOptionsWhere<ObjectLiteral> => {
      return {
        ...stillToTellOf(table),
        createdAt: QueryHelper.lessThanEqualTo(due),
      } as FindOptionsWhere<ObjectLiteral>;
    };

    /*
     * The dispatcher's look for whether a job has a row to tell of
     * (OwnerNotificationDispatch.getExistsPart, #12153): the job's read as
     * TypeORM writes it - deleted rows left out - in an EXISTS, one part of
     * its statement.
     */
    const probeOf: (
      table: string,
      where: FindOptionsWhere<ObjectLiteral>,
    ) => { sql: string; parameters: Array<unknown> } = (
      table: string,
      where: FindOptionsWhere<ObjectLiteral>,
    ): { sql: string; parameters: Array<unknown> } => {
      const [sql, parameters] = database
        .getRepository<ObjectLiteral>(metadataOf(table).target)
        .createQueryBuilder("pending")
        .select("1")
        .setFindOptions({ where })
        .getQueryAndParameters();

      return {
        sql: `SELECT 0::integer AS "source", NULL::text AS "kind" WHERE EXISTS (${sql})`,
        parameters,
      };
    };

    /*
     * The job's page (OwnerNotificationBacklog.forEachToNotify): the rows
     * not yet told of, oldest first - ties by id, as DatabaseService adds -
     * a page at a time, each with the columns the job tells of; those left
     * out by id when it could not take them.
     */
    const pageOf: (
      table: string,
      leftOut?: Array<string>,
    ) => { sql: string; parameters: Array<unknown>; idAlias: string } = (
      table: string,
      leftOut?: Array<string>,
    ): { sql: string; parameters: Array<unknown>; idAlias: string } => {
      return findOf(table, {
        where: {
          ...stillToTellOf(table),
          ...(leftOut && leftOut.length > 0 ? { _id: Not(In(leftOut)) } : {}),
        },
        select: { _id: true, createdAt: true, updatedAt: true },
        order: { createdAt: "ASC", _id: "ASC" },
        skip: 0,
        take: PAGE_SIZE,
        withDeleted: false,
      });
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

    const idsFound: (read: {
      sql: string;
      parameters: Array<unknown>;
      idAlias: string;
    }) => Promise<Array<string>> = async (read: {
      sql: string;
      parameters: Array<unknown>;
      idAlias: string;
    }): Promise<Array<string>> => {
      return (await query(read.sql, read.parameters)).map(
        (row: Record<string, string>): string => {
          return row[read.idAlias]!;
        },
      );
    };

    // The rows still to tell of, oldest first, as the table holds them.
    const backlogInOrder: (table: string) => Promise<Array<string>> = async (
      table: string,
    ): Promise<Array<string>> => {
      const flag: Flag = flagOf(table);

      return (
        await query(
          `SELECT "_id"::text AS id FROM ${copyOf(table)}
            WHERE "${flag.column}" = false AND "deletedAt" IS NULL
            ORDER BY "createdAt", "_id"`,
        )
      ).map((row: { id: string }): string => {
        return row.id;
      });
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
      const builds: Array<RegExpExecArray> = [];
      const drops: Array<string> = [];

      for (const statement of up) {
        const build: RegExpExecArray | null =
          CREATE_BACKLOG_INDEX.exec(statement);
        const drop: RegExpExecArray | null = DROP_INDEX.exec(statement);

        if (build) {
          builds.push(build);
        } else if (drop) {
          drops.push(drop[1]!);
          droppedNames.add(drop[1]!);
        } else {
          throw new Error(`${MIGRATION.name}'s up() runs ${statement}`);
        }
      }

      database = new DataSource({
        type: "postgres",
        host:
          process.env["NOTIFY_ONCE_INDEX_TEST_DATABASE_HOST"] || "localhost",
        port: Number(
          process.env["NOTIFY_ONCE_INDEX_TEST_DATABASE_PORT"] ||
            process.env["DATABASE_PORT"] ||
            5432,
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["NOTIFY_ONCE_INDEX_TEST_DATABASE_NAME"] ||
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

      // Each flag's full index, as down() builds it again.
      const fullIndexes: Array<FullIndex> = [];

      for (const statement of await statementsOf((runner: QueryRunner) => {
        return MIGRATION.down(runner);
      })) {
        const build: RegExpExecArray | null = CREATE_FULL_INDEX.exec(statement);

        if (build) {
          fullIndexes.push({
            table: build[2]!,
            column: build[3]!,
            full: build[1]!,
          });
        }
      }

      flags = builds.map((build: RegExpExecArray): Flag => {
        return {
          table: build[2]!,
          column: build[3]!,
          backlog: build[1]!,
          full:
            fullIndexes.find((candidate: FullIndex): boolean => {
              return (
                candidate.table === build[2] && candidate.column === build[3]
              );
            })?.full || "",
        };
      });

      unreadFlags = fullIndexes.filter((candidate: FullIndex): boolean => {
        return !flags.some((flag: Flag): boolean => {
          return flag.table === candidate.table;
        });
      });

      /*
       * The indexes later migrations build on these tables: not there when
       * this one ran, so not copied - the backlog index of an episode's
       * public notes, which #12667's job reads.
       */
      const builtLater: Array<string> = [];

      for (const statement of await statementsOf((runner: QueryRunner) => {
        return new IndexIncidentEpisodePublicNotesStillToTell1809189250000().up(
          runner,
        );
      })) {
        const build: RegExpExecArray | null =
          CREATE_BACKLOG_INDEX.exec(statement);

        if (!build) {
          throw new Error(`A later migration runs ${statement}`);
        }

        builtLater.push(build[1]!);
      }

      const migrationsIndexes: Set<string> = new Set([
        ...drops,
        ...flags.map((flag: Flag): string => {
          return flag.backlog;
        }),
        ...builtLater,
      ]);

      for (const flag of flags) {
        await copyTable(flag.table);
        await fill(flag);
        await copyIndexes(flag.table, migrationsIndexes);
      }

      for (const unread of unreadFlags) {
        await copyTable(unread.table);
        await fillUnread(unread);
        await copyIndexes(unread.table, migrationsIndexes);
      }

      for (const copied of [...flags, ...unreadFlags]) {
        await query(`ANALYZE ${copyOf(copied.table)}`);
      }

      /*
       * The indexes before: down() builds the full ones again, and drops the
       * new ones. After the ANALYZE, so each build's count of its entries
       * stands: ANALYZE would put an estimate from a sample in its place.
       */
      await runOnCopies((runner: QueryRunner) => {
        return MIGRATION.down(runner);
      });

      for (const flag of flags) {
        pageBefore.set(flag.table, await idsFound(pageOf(flag.table)));
      }
      // Copying, filling and indexing 23 tables, one of a million rows, outlasts the default.
    }, 1_800_000);

    afterAll(async () => {
      jest.restoreAllMocks();

      if (database?.isInitialized) {
        await query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    // A table's columns (no defaults, no NOT NULL but its id), empty.
    async function copyTable(table: string): Promise<void> {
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
    }

    // Public's indexes of a table, but the migration's, built on the filled copy.
    async function copyIndexes(
      table: string,
      migrationsIndexes: Set<string>,
    ): Promise<void> {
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
        await query(
          index.definition.replace(ON_TABLE, ` ON ${copyOf(table)} USING `),
        );
      }
    }

    /*
     * Rows told of long ago, one a second; the backlog spread among them
     * from the oldest on - a row whose job failed a year ago is still to
     * tell - two at a time at the same instant, so the page's order rests
     * on the id too; and a few rows still to tell of that were deleted.
     */
    async function fill(flag: Flag): Promise<void> {
      const told: number =
        flag.table === LARGEST_TABLE
          ? NOTIFIED_ROWS
          : NOTIFIED_ROWS_PER_OTHER_TABLE;
      const backlog: number = backlogOf(flag.table);
      const copy: string = copyOf(flag.table);
      // What else the job asks of a row, written on every row: a public note, published.
      const alsoRead: Array<[string, boolean]> = Object.entries(
        ALSO_READ[flag.table] || {},
      );
      const columns: string = [
        `"_id", "createdAt", "updatedAt", "deletedAt", "${flag.column}"`,
        ...alsoRead.map(([column]: [string, boolean]): string => {
          return `"${column}"`;
        }),
      ].join(", ");
      const alsoValues: string = alsoRead
        .map(([, value]: [string, boolean]): string => {
          return `, ${value}`;
        })
        .join("");

      await query(
        `INSERT INTO ${copy} (${columns})
         SELECT md5('${flag.table}-told-' || n)::uuid,
                timestamp '2025-01-01' + n * interval '1 second',
                timestamp '2025-01-01' + n * interval '1 second',
                NULL, true${alsoValues}
           FROM generate_series(1, ${told}) AS n`,
      );
      await query(
        `INSERT INTO ${copy} (${columns})
         SELECT md5('${flag.table}-backlog-' || n)::uuid,
                timestamp '2025-01-01' + (n / 2) * ${Math.floor(told / backlog) * 2} * interval '1 second' + interval '500 milliseconds',
                timestamp '2025-01-01' + (n / 2) * ${Math.floor(told / backlog) * 2} * interval '1 second' + interval '500 milliseconds',
                NULL, false${alsoValues}
           FROM generate_series(0, ${backlog - 1}) AS n`,
      );
      await query(
        `INSERT INTO ${copy} (${columns})
         SELECT md5('${flag.table}-deleted-' || n)::uuid,
                timestamp '2024-12-31' + n * interval '1 second',
                timestamp '2024-12-31' + n * interval '1 second',
                timestamp '2025-01-01', false${alsoValues}
           FROM generate_series(1, ${DELETED_PER_TABLE}) AS n`,
      );
    }

    // The table of the flag no job read then: every row as written, its flag never set.
    async function fillUnread(unread: FullIndex): Promise<void> {
      await query(
        `INSERT INTO ${copyOf(unread.table)} ("_id", "createdAt", "updatedAt", "${unread.column}")
         SELECT md5('${unread.table}-written-' || n)::uuid,
                timestamp '2025-01-01' + n * interval '1 second',
                timestamp '2025-01-01' + n * interval '1 second',
                false
           FROM generate_series(1, ${ROWS_OF_UNREAD_TABLE}) AS n`,
      );
    }

    test("the migration indexes the 22 flags a job reads, each in place of the full index down() builds again", () => {
      expect(flags).toHaveLength(22);

      for (const flag of flags) {
        expect({ table: flag.table, full: flag.full }).toEqual({
          table: flag.table,
          full: expect.stringMatching(/^IDX_\w+$/),
        });
        expect(droppedNames.has(flag.full)).toBe(true);
      }
    });

    test("the migration drops the full index of the flag no job read then, an episode's public note's, and builds nothing in its place", () => {
      expect(unreadFlags).toEqual([
        {
          table: "IncidentEpisodePublicNote",
          column: "isOwnerNotified",
          full: expect.stringMatching(/^IDX_\w+$/),
        },
      ]);
      expect(droppedNames.has(unreadFlags[0]!.full)).toBe(true);
      // Every index up() drops is one of the 23 flags'.
      expect(droppedNames.size).toBe(flags.length + unreadFlags.length);
    });

    test("before: each flag's index holds an entry for every row, told of or not", async () => {
      for (const flag of [...flags, ...unreadFlags]) {
        const rows: Array<{ count: number }> = await query(
          `SELECT count(*)::int AS count FROM ${copyOf(flag.table)}`,
        );

        expect(await indexNamesOf(flag.table)).toContain(flag.full);
        expect({
          index: flag.full,
          entries: (await sizeOf(flag.full)).entries,
        }).toEqual({ index: flag.full, entries: rows[0]!.count });
      }

      // Every row of the largest table: far more than a megabyte.
      expect((await sizeOf(flagOf(LARGEST_TABLE).full)).bytes).toBeGreaterThan(
        ONE_MEGABYTE,
      );
    });

    test("before: the job's page sorts the rows it finds", async () => {
      for (const flag of flags) {
        const page: { sql: string; parameters: Array<unknown> } = pageOf(
          flag.table,
        );

        expect({
          table: flag.table,
          sorts: (await planOf(page.sql, page.parameters)).sorts,
        }).toEqual({ table: flag.table, sorts: true });
      }
    });

    test("before: the page is the oldest rows still to tell of, ties by id, and no deleted row", async () => {
      for (const flag of flags) {
        const expected: Array<string> = (
          await backlogInOrder(flag.table)
        ).slice(0, PAGE_SIZE);

        expect(expected).toHaveLength(
          Math.min(PAGE_SIZE, backlogOf(flag.table)),
        );
        expect({
          table: flag.table,
          page: pageBefore.get(flag.table),
        }).toEqual({ table: flag.table, page: expected });
      }
    });

    test("migrates: each full index goes, and the new one holds exactly the rows still to tell of", async () => {
      await migrateOnce();

      for (const flag of flags) {
        const names: Array<string> = await indexNamesOf(flag.table);

        expect(names).not.toContain(flag.full);
        expect(names).toContain(flag.backlog);
        expect({
          index: flag.backlog,
          entries: (await sizeOf(flag.backlog)).entries,
        }).toEqual({ index: flag.backlog, entries: backlogOf(flag.table) });
      }
    });

    test("migrates: the flag no job read then is left in no index", async () => {
      await migrateOnce();

      for (const unread of unreadFlags) {
        expect(await indexNamesOf(unread.table)).not.toContain(unread.full);
        expect({
          table: unread.table,
          indexes: await indexesHolding(unread.table, unread.column),
        }).toEqual({ table: unread.table, indexes: [] });
      }
    });

    test(`after: the new index is under 1 MB on a table of ${NOTIFIED_ROWS} rows told of`, async () => {
      await migrateOnce();

      const size: { entries: number; bytes: number } = await sizeOf(
        flagOf(LARGEST_TABLE).backlog,
      );

      expect(size.entries).toBe(BACKLOG_OF_LARGEST_TABLE);
      expect(size.bytes).toBeLessThan(ONE_MEGABYTE);
    });

    test("after: the job's page is an Index Scan of the new index alone, in the job's order, with no Sort", async () => {
      await migrateOnce();

      for (const flag of flags) {
        const page: { sql: string; parameters: Array<unknown> } = pageOf(
          flag.table,
        );

        expect(page.sql).toContain(`"deletedAt" IS NULL`);
        expect({
          table: flag.table,
          plan: await planOf(page.sql, page.parameters),
        }).toEqual({
          table: flag.table,
          plan: {
            indexes: [flag.backlog],
            indexReads: ["Index Scan"],
            sorts: false,
            readsWholeTable: false,
          },
        });
      }
    });

    test("after: the page finds the same rows in the same order", async () => {
      await migrateOnce();

      for (const flag of flags) {
        expect({
          table: flag.table,
          page: await idsFound(pageOf(flag.table)),
        }).toEqual({ table: flag.table, page: pageBefore.get(flag.table) });
      }
    });

    test("after: a page that leaves rows out by id still reads the new index alone, in order", async () => {
      await migrateOnce();

      const leftOut: Array<string> = pageBefore
        .get(LARGEST_TABLE)!
        .slice(0, 10);
      const page: { sql: string; parameters: Array<unknown>; idAlias: string } =
        pageOf(LARGEST_TABLE, leftOut);

      expect(await planOf(page.sql, page.parameters)).toEqual({
        indexes: [flagOf(LARGEST_TABLE).backlog],
        indexReads: ["Index Scan"],
        sorts: false,
        readsWholeTable: false,
      });
      expect(await idsFound(page)).toEqual(
        (await backlogInOrder(LARGEST_TABLE)).slice(10, 10 + PAGE_SIZE),
      );
    });

    test("after: Alert's and Incident's created read (findCreatedNotificationsDue) reads the new index alone", async () => {
      await migrateOnce();

      for (const table of ["Alert", "Incident"]) {
        const flag: Flag = flagOf(table);
        const backlog: Array<string> = await backlogInOrder(table);
        // Created before the newest half of the backlog: what is due.
        const due: Array<{ createdAt: Date }> = await query(
          `SELECT "createdAt" FROM ${copyOf(table)} WHERE "_id" = $1`,
          [backlog[Math.floor(backlog.length / 2)]],
        );
        // findAllBy's page: no order of its own, so newest first, ties by id.
        const read: {
          sql: string;
          parameters: Array<unknown>;
          idAlias: string;
        } = findOf(table, {
          where: createdDueOf(table, due[0]!.createdAt),
          select: { _id: true, createdAt: true, updatedAt: true },
          order: { createdAt: "DESC", _id: "ASC" },
          skip: 0,
          take: LIMIT_MAX,
          withDeleted: false,
        });
        const plan: Plan = await planOf(read.sql, read.parameters);

        expect({
          table,
          indexes: plan.indexes,
          readsWholeTable: plan.readsWholeTable,
        }).toEqual({ table, indexes: [flag.backlog], readsWholeTable: false });

        const found: Array<string> = await idsFound(read);
        const dueRows: Array<{ id: string }> = await query(
          `SELECT "_id"::text AS id FROM ${copyOf(table)}
            WHERE "${flag.column}" = false AND "deletedAt" IS NULL AND "createdAt" <= $1
            ORDER BY "createdAt" DESC, "_id" ASC`,
          [due[0]!.createdAt],
        );

        expect(found).toEqual(
          dueRows.map((row: { id: string }): string => {
            return row.id;
          }),
        );
      }
    });

    test("after: the dispatcher's look for a row still to tell of (#12153) reads the new index alone, on every table, and finds one", async () => {
      await migrateOnce();

      // Alert's and Incident's created job looks for what is due: the oldest still to tell of is.
      const lookOf: (
        flag: Flag,
      ) => Promise<{ sql: string; parameters: Array<unknown> }> = async (
        flag: Flag,
      ): Promise<{ sql: string; parameters: Array<unknown> }> => {
        if (flag.table !== "Alert" && flag.table !== "Incident") {
          return probeOf(flag.table, stillToTellOf(flag.table));
        }

        const oldest: Array<{ createdAt: Date }> = await query(
          `SELECT "createdAt" FROM ${copyOf(flag.table)} WHERE "_id" = $1`,
          [(await backlogInOrder(flag.table))[0]],
        );

        return probeOf(
          flag.table,
          createdDueOf(flag.table, oldest[0]!.createdAt),
        );
      };

      for (const flag of flags) {
        const look: { sql: string; parameters: Array<unknown> } =
          await lookOf(flag);
        const plan: Plan = await planOf(look.sql, look.parameters);

        expect(look.sql).toContain(`"deletedAt" IS NULL`);
        expect({
          table: flag.table,
          indexes: plan.indexes,
          readsWholeTable: plan.readsWholeTable,
        }).toEqual({
          table: flag.table,
          indexes: [flag.backlog],
          readsWholeTable: false,
        });
        expect({
          table: flag.table,
          found: (await query(look.sql, look.parameters)).length,
        }).toEqual({ table: flag.table, found: 1 });
      }
    });

    test("after: a row written still to tell of is read in its turn, and once told of it leaves the index at the next vacuum", async () => {
      await migrateOnce();

      const flag: Flag = flagOf(LARGEST_TABLE);
      const copy: string = copyOf(LARGEST_TABLE);
      const oldest: Array<string> = (await backlogInOrder(LARGEST_TABLE)).slice(
        0,
        PAGE_SIZE,
      );

      // Newer than every row: the page still starts with the oldest still to tell of.
      await query(
        `INSERT INTO ${copy} ("_id", "createdAt", "updatedAt", "${flag.column}")
         SELECT md5('${LARGEST_TABLE}-after-' || n)::uuid,
                timestamp '2027-01-01' + n * interval '1 second',
                timestamp '2027-01-01' + n * interval '1 second',
                false
           FROM generate_series(1, ${NOTIFIED_AFTER}) AS n`,
      );

      expect(await idsFound(pageOf(LARGEST_TABLE))).toEqual(oldest);

      // The job tells of them: its take moves each flag from false to true.
      const told: Array<{ count: number }> = await query(
        `WITH taken AS (
           UPDATE ${copy} SET "${flag.column}" = true
            WHERE "createdAt" >= timestamp '2027-01-01' AND "${flag.column}" = false
           RETURNING 1
         ) SELECT count(*)::int AS count FROM taken`,
      );
      expect(told[0]!.count).toBe(NOTIFIED_AFTER);

      /*
       * Its indexes cleaned however few pages hold dead rows (VACUUM may
       * pass them by), by this backend alone: a parallel vacuum of a large
       * table asks for more shared memory than a container's /dev/shm holds.
       */
      await query(`VACUUM (INDEX_CLEANUP ON, PARALLEL 0) ${copy}`);

      const size: { entries: number; bytes: number } = await sizeOf(
        flag.backlog,
      );
      expect(size.entries).toBe(BACKLOG_OF_LARGEST_TABLE);
      expect(size.bytes).toBeLessThan(ONE_MEGABYTE);
      expect(await idsFound(pageOf(LARGEST_TABLE))).toEqual(oldest);
    });

    test("after: running up() again changes nothing", async () => {
      await migrateOnce();

      const before: Array<Array<string>> = [];
      for (const flag of [...flags, ...unreadFlags]) {
        before.push(await indexNamesOf(flag.table));
      }

      await runOnCopies((runner: QueryRunner) => {
        return MIGRATION.up(runner);
      });

      const after: Array<Array<string>> = [];
      for (const flag of [...flags, ...unreadFlags]) {
        after.push(await indexNamesOf(flag.table));
      }

      expect(after).toEqual(before);
    });

    // Last: it tells of every row.
    test("after: with every row told of - an idle install - the dispatcher's look still reads the new index alone, and finds none", async () => {
      await migrateOnce();

      for (const flag of flags) {
        const copy: string = copyOf(flag.table);

        // The job tells of every row still to tell of; the deleted ones stay untold.
        await query(
          `UPDATE ${copy} SET "${flag.column}" = true
            WHERE "${flag.column}" = false AND "deletedAt" IS NULL`,
        );
        // The statistics of an install with nothing to tell, and every told row out of the index.
        await query(`VACUUM (INDEX_CLEANUP ON, PARALLEL 0, ANALYZE) ${copy}`);

        expect({
          index: flag.backlog,
          entries: (await sizeOf(flag.backlog)).entries,
        }).toEqual({ index: flag.backlog, entries: 0 });

        const look: { sql: string; parameters: Array<unknown> } = probeOf(
          flag.table,
          stillToTellOf(flag.table),
        );
        const plan: Plan = await planOf(look.sql, look.parameters);

        expect({
          table: flag.table,
          indexes: plan.indexes,
          readsWholeTable: plan.readsWholeTable,
        }).toEqual({
          table: flag.table,
          indexes: [flag.backlog],
          readsWholeTable: false,
        });
        expect({
          table: flag.table,
          found: (await query(look.sql, look.parameters)).length,
        }).toEqual({ table: flag.table, found: 0 });
      }
    });
  },
);
