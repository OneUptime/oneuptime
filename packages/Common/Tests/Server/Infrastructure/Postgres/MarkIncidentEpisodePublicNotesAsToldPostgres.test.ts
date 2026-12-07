import Entities from "../../../../Models/DatabaseModels/Index";
import IncidentEpisodePublicNote from "../../../../Models/DatabaseModels/IncidentEpisodePublicNote";
import OnlineDdl from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { MarkIncidentEpisodePublicNotesAsTold1809189240000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189240000-MarkIncidentEpisodePublicNotesAsTold";
import { IndexIncidentEpisodePublicNotesStillToTell1809189250000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189250000-IndexIncidentEpisodePublicNotesStillToTell";
import logger from "../../../../Server/Utils/Logger";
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
  FindOptionsWhere,
  ObjectLiteral,
  QueryRunner,
  SelectQueryBuilder,
} from "typeorm";

/*
 * AN EPISODE'S PUBLISHED PUBLIC NOTES ARE MARKED TOLD, AND THE NOTES STILL
 * TO TELL OF ARE INDEXED, ON POSTGRES (#12667).
 *
 * Every public note posted on an incident episode was written not told of
 * yet, and nothing told its owners. The job that does comes in the same
 * release; before it runs, MarkIncidentEpisodePublicNotesAsTold marks the
 * published notes told, and IndexIncidentEpisodePublicNotesStillToTell
 * builds the index of the notes still to tell of. On a copy of
 * IncidentEpisodePublicNote - public's columns and indexes, as they were
 * before these migrations - holding the notes of an install that never told
 * of one:
 *
 *   - the mark tells of every published note and only those: a note
 *     waiting for approval, or rejected, is left for its owners to hear of
 *     once it is published; no other column changes, and running it again
 *     rewrites no row;
 *   - the index holds the notes still to tell of alone, under the
 *     generated name and definition;
 *   - the job's page (OwnerNotificationBacklog.forEachToNotify's findBy, as
 *     TypeORM writes it, with the job's own query) reads the new index
 *     alone, in the job's order, with no Sort, and finds the notes posted
 *     since, oldest first; so does the dispatcher's look each minute
 *     (OwnerNotificationDispatch, #12153), with notes to tell of and with
 *     none;
 *   - down() drops the index, and up() builds it again.
 *
 * Opt in with RUN_POSTGRES_NOTIFY_ONCE_INDEX_TESTS=true against a Postgres
 * migrated to the current head, e.g.
 *
 *   RUN_POSTGRES_NOTIFY_ONCE_INDEX_TESTS=true \
 *   NOTIFY_ONCE_INDEX_TEST_DATABASE_HOST=127.0.0.1 \
 *   NOTIFY_ONCE_INDEX_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Infrastructure/Postgres/MarkIncidentEpisodePublicNotesAsToldPostgres.test.ts
 *
 * CI runs it in .github/workflows/postgres-schema-drift.yaml. Only the
 * table's columns and indexes are copied from public, into a uniquely named
 * schema that is dropped afterwards; every row is synthetic.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_NOTIFY_ONCE_INDEX_TESTS"] === "true"
    ? describe
    : describe.skip;

const TABLE: string = "IncidentEpisodePublicNote";

const MARK: MarkIncidentEpisodePublicNotesAsTold1809189240000 =
  new MarkIncidentEpisodePublicNotesAsTold1809189240000();
const INDEX: IndexIncidentEpisodePublicNotesStillToTell1809189250000 =
  new IndexIncidentEpisodePublicNotesStillToTell1809189250000();

// The notes posted before the release: published, every one still to tell of.
const PUBLISHED_NOTES: number = 20_000;
// Notes waiting for approval, or rejected: not published.
const WAITING_NOTES: number = 12;
// Deleted notes: never read, never indexed.
const DELETED_PUBLISHED_NOTES: number = 5;
const DELETED_WAITING_NOTES: number = 3;
// Notes posted after the release, before the job ran.
const POSTED_SINCE: number = 7;

// OwnerNotificationBacklog's OWNER_NOTIFICATION_PAGE_SIZE.
const PAGE_SIZE: number = 100;

// pg_get_indexdef's " ON <table> USING ", to point at the copy.
const ON_TABLE: RegExp = / ON (?:public\.)?"?\w+"? USING /;

// The generator's statement, as the migration hands it to OnlineDdl.
const CREATE_BACKLOG_INDEX: RegExp =
  /^CREATE INDEX "(\w+)" ON "IncidentEpisodePublicNote" \("createdAt", "_id"\) WHERE "isOwnerNotified" = false AND "deletedAt" IS NULL$/;

// What the job reads as still to tell of, as it pages and as the dispatcher looks.
const STILL_TO_TELL_OF: FindOptionsWhere<ObjectLiteral> = {
  isOwnerNotified: false,
  isPublished: true,
};

interface Plan {
  // The index each index node reads, depth first.
  indexes: Array<string>;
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

  return {
    indexes: nodes
      .filter((node: JSONObject): boolean => {
        return typeof node["Index Name"] === "string";
      })
      .map((node: JSONObject): string => {
        return node["Index Name"] as string;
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

// The statements a migration step hands OnlineDdl, unrun.
async function onlineStatementsOf(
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
  "an episode's published public notes are marked told, and the notes still to tell of indexed, on Postgres (#12667)",
  () => {
    const schema: string = `episode_notes_told_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")}`;
    const copy: string = `"${schema}"."${TABLE}"`;
    let database: DataSource;
    // The index up() builds, by its generated name.
    let backlogIndex: string = "";

    const query: (sql: string, parameters?: Array<unknown>) => Promise<any> = (
      sql: string,
      parameters?: Array<unknown>,
    ): Promise<any> => {
      return database.query(sql, parameters);
    };

    // Runs a migration step on the copy: its statements name public's table and index.
    const runOnCopy: (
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
        // UPDATE "IncidentEpisodePublicNote", CREATE INDEX ... ON it: the copy, first on the search path.
        await step(runner);
      } finally {
        spy.mockRestore();
        await runner.release();
      }
    };

    const countOf: (where: string) => Promise<number> = async (
      where: string,
    ): Promise<number> => {
      return (
        await query(`SELECT count(*)::int AS count FROM ${copy} WHERE ${where}`)
      )[0].count;
    };

    // The copy's valid indexes, by name.
    const indexNames: () => Promise<Array<string>> = async (): Promise<
      Array<string>
    > => {
      return (
        await query(
          `SELECT ic.relname AS name FROM pg_index i
             JOIN pg_class ic ON ic.oid = i.indexrelid
            WHERE i.indrelid = $1::regclass AND i.indisvalid
            ORDER BY 1`,
          [copy],
        )
      ).map((row: { name: string }): string => {
        return row.name;
      });
    };

    // The entries an index holds, as its build or the last vacuum counted them.
    const entriesOf: (index: string) => Promise<number> = async (
      index: string,
    ): Promise<number> => {
      return (
        await query(
          `SELECT c.reltuples::int AS entries FROM pg_class c
             JOIN pg_namespace n ON n.oid = c.relnamespace
            WHERE n.nspname = $1 AND c.relname = $2`,
          [schema, index],
        )
      )[0].entries;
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

    /*
     * The job's page (OwnerNotificationBacklog.forEachToNotify): the
     * published notes not told of yet, oldest first - ties by id - a page at
     * a time, as TypeORM writes it, deleted notes left out.
     */
    const pageOf: () => {
      sql: string;
      parameters: Array<unknown>;
      idAlias: string;
    } = (): { sql: string; parameters: Array<unknown>; idAlias: string } => {
      const builder: SelectQueryBuilder<ObjectLiteral> = database
        .getRepository<ObjectLiteral>(IncidentEpisodePublicNote)
        .createQueryBuilder()
        .setFindOptions({
          where: STILL_TO_TELL_OF,
          select: { _id: true, createdAt: true, updatedAt: true },
          order: { createdAt: "ASC", _id: "ASC" },
          skip: 0,
          take: PAGE_SIZE,
          withDeleted: false,
        });
      const [sql, parameters] = builder.getQueryAndParameters();

      return { sql, parameters, idAlias: `${builder.alias}__id` };
    };

    /*
     * The dispatcher's look for whether the job has a note to tell of
     * (OwnerNotificationDispatch.getExistsPart, #12153): the job's read in
     * an EXISTS.
     */
    const lookOf: () => { sql: string; parameters: Array<unknown> } = (): {
      sql: string;
      parameters: Array<unknown>;
    } => {
      const [sql, parameters] = database
        .getRepository<ObjectLiteral>(IncidentEpisodePublicNote)
        .createQueryBuilder("pending")
        .select("1")
        .setFindOptions({ where: STILL_TO_TELL_OF })
        .getQueryAndParameters();

      return {
        sql: `SELECT 0::integer AS "source", NULL::text AS "kind" WHERE EXISTS (${sql})`,
        parameters,
      };
    };

    const insert: (data: {
      label: string;
      count: number;
      from: string;
      isPublished: boolean;
      isDeleted: boolean;
    }) => Promise<void> = async (data: {
      label: string;
      count: number;
      from: string;
      isPublished: boolean;
      isDeleted: boolean;
    }): Promise<void> => {
      // Two at a time at the same instant, so the page's order rests on the id too.
      await query(
        `INSERT INTO ${copy} ("_id", "createdAt", "updatedAt", "deletedAt", "isOwnerNotified", "isPublished")
         SELECT md5('${data.label}-' || n)::uuid,
                timestamp '${data.from}' + (n / 2) * interval '1 second',
                timestamp '${data.from}' + (n / 2) * interval '1 second',
                ${data.isDeleted ? `timestamp '${data.from}'` : "NULL"},
                false,
                ${data.isPublished}
           FROM generate_series(1, ${data.count}) AS n`,
      );
    };

    beforeAll(async () => {
      for (const silenced of ["debug", "info", "warn"] as const) {
        jest.spyOn(logger, silenced).mockImplementation((): void => {
          return undefined;
        });
      }

      const builds: Array<string> = await onlineStatementsOf(
        (runner: QueryRunner) => {
          return INDEX.up(runner);
        },
      );
      const build: RegExpExecArray | null = CREATE_BACKLOG_INDEX.exec(
        builds[0] || "",
      );

      if (builds.length !== 1 || !build) {
        throw new Error(`${INDEX.name}'s up() runs ${builds.join("; ")}`);
      }

      backlogIndex = build[1]!;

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
        // One connection, its search_path on the copy.
        extra: { options: `-c search_path=${schema}`, max: 1 },
      });
      await database.initialize();
      await query(`CREATE SCHEMA "${schema}"`);

      // The table's columns (no defaults, no NOT NULL but its id), empty.
      await query(`CREATE TABLE ${copy} (LIKE public."${TABLE}")`);

      const required: Array<{ column_name: string }> = await query(
        `SELECT column_name FROM information_schema.columns
          WHERE table_schema = $1 AND table_name = $2
            AND is_nullable = 'NO' AND column_name <> '_id'`,
        [schema, TABLE],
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

      // The notes of an install that never told of one.
      await insert({
        label: "published",
        count: PUBLISHED_NOTES,
        from: "2026-01-01",
        isPublished: true,
        isDeleted: false,
      });
      await insert({
        label: "waiting",
        count: WAITING_NOTES,
        from: "2026-03-01",
        isPublished: false,
        isDeleted: false,
      });
      await insert({
        label: "deleted-published",
        count: DELETED_PUBLISHED_NOTES,
        from: "2026-02-01",
        isPublished: true,
        isDeleted: true,
      });
      await insert({
        label: "deleted-waiting",
        count: DELETED_WAITING_NOTES,
        from: "2026-02-02",
        isPublished: false,
        isDeleted: true,
      });

      // Public's indexes of the table, but the one these migrations build: as they were before.
      const indexes: Array<{ name: string; definition: string }> = await query(
        `SELECT ic.relname AS name, pg_get_indexdef(i.indexrelid) AS definition
           FROM pg_index i
           JOIN pg_class ic ON ic.oid = i.indexrelid
          WHERE i.indrelid = $1::regclass AND i.indisvalid`,
        [`public."${TABLE}"`],
      );

      for (const index of indexes) {
        if (index.name === backlogIndex) {
          continue;
        }

        if (!ON_TABLE.test(index.definition)) {
          throw new Error(
            `Cannot copy an index of ${TABLE}: ${index.definition}`,
          );
        }

        // Under its own name, in the copy's schema: an index lives beside its table.
        await query(index.definition.replace(ON_TABLE, ` ON ${copy} USING `));
      }

      await query(`ANALYZE ${copy}`);
      // Copying and filling the table, and building its indexes.
    }, 600_000);

    afterAll(async () => {
      jest.restoreAllMocks();

      if (database?.isInitialized) {
        await query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    test("the index up() builds is the backlog every other note has, under the generated name", () => {
      expect(backlogIndex).toMatch(/^IDX_\w+$/);
    });

    test("before: every note is still to tell of, and no index of the copy holds the flag", async () => {
      expect(await countOf(`"isOwnerNotified" = false`)).toBe(
        PUBLISHED_NOTES +
          WAITING_NOTES +
          DELETED_PUBLISHED_NOTES +
          DELETED_WAITING_NOTES,
      );

      const holdingTheFlag: Array<{ name: string }> = await query(
        `SELECT ic.relname AS name FROM pg_index i
           JOIN pg_class ic ON ic.oid = i.indexrelid
          WHERE i.indrelid = $1::regclass
            AND pg_get_indexdef(i.indexrelid) LIKE '%"isOwnerNotified"%'`,
        [copy],
      );

      expect(holdingTheFlag).toEqual([]);
    });

    test("the mark tells of every published note, and leaves each one waiting for approval to tell of once it is published", async () => {
      await runOnCopy((runner: QueryRunner) => {
        return MARK.up(runner);
      });

      expect({
        publishedStillToTellOf: await countOf(
          `"isOwnerNotified" = false AND "isPublished" = true`,
        ),
        publishedTold: await countOf(
          `"isOwnerNotified" = true AND "isPublished" = true`,
        ),
        waitingStillToTellOf: await countOf(
          `"isOwnerNotified" = false AND "isPublished" = false`,
        ),
        waitingTold: await countOf(
          `"isOwnerNotified" = true AND "isPublished" = false`,
        ),
      }).toEqual({
        publishedStillToTellOf: 0,
        publishedTold: PUBLISHED_NOTES + DELETED_PUBLISHED_NOTES,
        waitingStillToTellOf: WAITING_NOTES + DELETED_WAITING_NOTES,
        waitingTold: 0,
      });

      // No other column changed: not even when the note was last updated.
      expect(await countOf(`"updatedAt" <> "createdAt"`)).toBe(0);
      expect(await countOf(`"isPublished" IS NULL`)).toBe(0);

      // Statistics as autovacuum would gather them after a mass update.
      await query(`ANALYZE ${copy}`);
    });

    test("the mark again rewrites no row", async () => {
      const before: Array<{ id: string; version: string }> = await query(
        `SELECT "_id"::text AS id, xmin::text AS version FROM ${copy} ORDER BY 1`,
      );

      await runOnCopy((runner: QueryRunner) => {
        return MARK.up(runner);
      });

      expect(
        await query(
          `SELECT "_id"::text AS id, xmin::text AS version FROM ${copy} ORDER BY 1`,
        ),
      ).toEqual(before);
    });

    test("the index, built online, holds the notes still to tell of alone: those waiting for approval", async () => {
      await runOnCopy((runner: QueryRunner) => {
        return INDEX.up(runner);
      });

      expect(await indexNames()).toContain(backlogIndex);
      expect(await entriesOf(backlogIndex)).toBe(WAITING_NOTES);

      const definition: Array<{ definition: string }> = await query(
        `SELECT pg_get_indexdef(c.oid) AS definition FROM pg_class c
           JOIN pg_namespace n ON n.oid = c.relnamespace
          WHERE n.nspname = $1 AND c.relname = $2`,
        [schema, backlogIndex],
      );

      expect(definition[0]!.definition).toBe(
        `CREATE INDEX "${backlogIndex}" ON ${schema}."${TABLE}" USING btree ("createdAt", _id) WHERE (("isOwnerNotified" = false) AND ("deletedAt" IS NULL))`,
      );
    });

    test("after: the job's page reads the new index alone, in its order, with no Sort, and finds the notes posted since, oldest first", async () => {
      await insert({
        label: "posted-since",
        count: POSTED_SINCE,
        from: "2026-12-05",
        isPublished: true,
        isDeleted: false,
      });

      const page: { sql: string; parameters: Array<unknown>; idAlias: string } =
        pageOf();

      expect(page.sql).toContain(`"deletedAt" IS NULL`);
      expect(await planOf(page.sql, page.parameters)).toEqual({
        indexes: [backlogIndex],
        sorts: false,
        readsWholeTable: false,
      });

      const found: Array<string> = (await query(page.sql, page.parameters)).map(
        (row: Record<string, string>): string => {
          return row[page.idAlias]!;
        },
      );
      const postedSince: Array<string> = (
        await query(
          `SELECT "_id"::text AS id FROM ${copy}
            WHERE "isOwnerNotified" = false AND "isPublished" = true AND "deletedAt" IS NULL
            ORDER BY "createdAt", "_id"`,
        )
      ).map((row: { id: string }): string => {
        return row.id;
      });

      expect(postedSince).toHaveLength(POSTED_SINCE);
      expect(found).toEqual(postedSince);
    });

    test("after: the dispatcher's look reads the new index alone, and finds a note to tell of", async () => {
      const look: { sql: string; parameters: Array<unknown> } = lookOf();
      const plan: Plan = await planOf(look.sql, look.parameters);

      expect(look.sql).toContain(`"deletedAt" IS NULL`);
      expect({
        indexes: plan.indexes,
        readsWholeTable: plan.readsWholeTable,
      }).toEqual({ indexes: [backlogIndex], readsWholeTable: false });
      expect(await query(look.sql, look.parameters)).toHaveLength(1);
    });

    test("after: once the job tells of them, the look still reads the new index alone, and finds none", async () => {
      // The job's take, note by note: the flag from false to true.
      await query(
        `UPDATE ${copy} SET "isOwnerNotified" = true
          WHERE "isOwnerNotified" = false AND "isPublished" = true AND "deletedAt" IS NULL`,
      );
      /*
       * The statistics of an install with nothing to tell, then the told
       * notes out of the index: the vacuum's count of its entries is exact,
       * where ANALYZE's would be an estimate from a sample.
       */
      await query(`ANALYZE ${copy}`);
      await query(`VACUUM (INDEX_CLEANUP ON, PARALLEL 0) ${copy}`);

      // The notes waiting for approval are all it holds.
      expect(await entriesOf(backlogIndex)).toBe(WAITING_NOTES);

      const look: { sql: string; parameters: Array<unknown> } = lookOf();
      const plan: Plan = await planOf(look.sql, look.parameters);

      expect({
        indexes: plan.indexes,
        readsWholeTable: plan.readsWholeTable,
      }).toEqual({ indexes: [backlogIndex], readsWholeTable: false });
      expect(await query(look.sql, look.parameters)).toHaveLength(0);
    });

    test("down() drops the index, and up() builds it again", async () => {
      await runOnCopy((runner: QueryRunner) => {
        return INDEX.down(runner);
      });

      expect(await indexNames()).not.toContain(backlogIndex);

      await runOnCopy((runner: QueryRunner) => {
        return INDEX.up(runner);
      });
      // Again: an index already built is left as it is.
      await runOnCopy((runner: QueryRunner) => {
        return INDEX.up(runner);
      });

      expect(
        (await indexNames()).filter((name: string): boolean => {
          return name === backlogIndex;
        }),
      ).toEqual([backlogIndex]);
    });
  },
);
