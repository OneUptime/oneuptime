import QueryHelper from "../../../../Server/Types/Database/QueryHelper";
import NewestFirstPages, {
  NewestFirstPageRead,
} from "../../../../Server/Utils/Database/NewestFirstPages";
import ObjectID from "../../../../Types/ObjectID";
import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";
import { DataSource, EntitySchema, Repository } from "typeorm";

/*
 * NEWEST FIRST, A PAGE AT A TIME, ON POSTGRES (#12328).
 *
 * A workspace summary reads the records of its window newest first, a
 * page at a time, each page found from the millisecond the last one ended
 * in (NewestFirstPages). Only a database answers whether that holds where
 * it matters: Postgres keeps createdAt to the microsecond and sorts by it,
 * node-postgres hands it to JavaScript cut down to the millisecond, and a
 * JavaScript date is sent back to the millisecond. Rows created in one
 * millisecond, and rows created by one statement - one now(), the very
 * same microsecond - must each be read once, in the order one read of them
 * all gives, however the pages fall.
 *
 * Opt in with RUN_POSTGRES_NEWEST_FIRST_PAGES_TESTS=true. Any Postgres
 * serves: the suite makes a schema of its own with one table of its own,
 * and drops it. Credentials from DATABASE_USERNAME / DATABASE_PASSWORD,
 * database from DATABASE_NAME, endpoint from
 * NEWEST_FIRST_PAGES_TEST_DATABASE_HOST / _PORT (default localhost:5400).
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_NEWEST_FIRST_PAGES_TESTS"] === "true"
    ? describe
    : describe.skip;

interface PagedRow {
  _id: string;
  projectId: string;
  createdAt: Date;
}

const PagedRowSchema: EntitySchema<PagedRow> = new EntitySchema<PagedRow>({
  name: "NewestFirstPagedRow",
  tableName: "NewestFirstPagedRow",
  columns: {
    _id: { type: "uuid", primary: true },
    projectId: { type: "uuid" },
    createdAt: { type: "timestamptz" },
  },
});

describePostgres("NewestFirstPages on Postgres", () => {
  const schema: string = `newest_first_pages_${ObjectID.generate()
    .toString()
    .replace(/-/g, "")}`;
  const projectId: string = ObjectID.generate().toString();
  const otherProjectId: string = ObjectID.generate().toString();
  const from: Date = new Date("2026-11-01T00:00:00.000Z");
  let database: DataSource;
  let rows: Repository<PagedRow>;

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host: process.env["NEWEST_FIRST_PAGES_TEST_DATABASE_HOST"] || "localhost",
      port: Number(
        process.env["NEWEST_FIRST_PAGES_TEST_DATABASE_PORT"] || "5400",
      ),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database: process.env["DATABASE_NAME"] || "oneuptimedb",
      entities: [PagedRowSchema],
      schema: schema,
      synchronize: false,
      extra: { options: `-c search_path=${schema}` },
    });
    await database.initialize();
    await database.query(`CREATE SCHEMA "${schema}"`);
    await database.query(
      `CREATE TABLE "${schema}"."NewestFirstPagedRow" ("_id" uuid PRIMARY KEY, "projectId" uuid NOT NULL, "createdAt" timestamptz NOT NULL DEFAULT now())`,
    );
    rows = database.getRepository(PagedRowSchema);

    const insertAt: (
      createdAt: string,
      project?: string,
    ) => Promise<void> = async (
      createdAt: string,
      project: string = projectId,
    ): Promise<void> => {
      await database.query(
        `INSERT INTO "${schema}"."NewestFirstPagedRow" ("_id", "projectId", "createdAt") VALUES ($1, $2, $3::timestamptz)`,
        [ObjectID.generate().toString(), project, createdAt],
      );
    };

    // One millisecond: microseconds apart, and two in the same microsecond.
    await insertAt("2026-11-20 10:00:00.000100+00");
    await insertAt("2026-11-20 10:00:00.000900+00");
    await insertAt("2026-11-20 10:00:00.000900+00");
    await insertAt("2026-11-20 10:00:00.000999+00");
    await insertAt("2026-11-20 10:00:00.001000+00");
    await insertAt("2026-11-20 09:59:59.999999+00");

    // 300 rows 137 microseconds apart: seven or eight to a millisecond.
    await database.query(
      `INSERT INTO "${schema}"."NewestFirstPagedRow" ("_id", "projectId", "createdAt") SELECT gen_random_uuid(), $1, '2026-11-18 08:00:00+00'::timestamptz + n * interval '137 microseconds' FROM generate_series(1, 300) AS n`,
      [projectId],
    );

    // 40 rows by one statement: one now(), the very same microsecond.
    await database.query(
      `INSERT INTO "${schema}"."NewestFirstPagedRow" ("_id", "projectId", "createdAt") SELECT gen_random_uuid(), $1, '2026-11-15 12:00:00.123456+00'::timestamptz FROM generate_series(1, 40)`,
      [projectId],
    );

    // Neither in the window, nor of the project.
    await insertAt("2026-10-31 23:59:59.999999+00");
    await insertAt("2026-11-19 00:00:00+00", otherProjectId);
  });

  afterAll(async () => {
    if (database?.isInitialized) {
      await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
      await database.destroy();
    }
  });

  async function readPage(read: NewestFirstPageRead): Promise<Array<PagedRow>> {
    return await rows.find({
      where: {
        projectId: projectId,
        createdAt: read.before
          ? QueryHelper.inBetween(from, read.before, { includesEnd: false })
          : QueryHelper.greaterThanEqualTo(from),
      },
      order: { createdAt: "DESC", _id: "ASC" },
      take: read.limit,
    });
  }

  async function allAtOnce(): Promise<Array<string>> {
    const all: Array<{ _id: string }> = await database.query(
      `SELECT "_id" FROM "${schema}"."NewestFirstPagedRow" WHERE "projectId" = $1 AND "createdAt" >= $2 ORDER BY "createdAt" DESC, "_id" ASC`,
      [projectId, from],
    );

    return all.map((row: { _id: string }): string => {
      return row._id;
    });
  }

  test("JavaScript reads a microsecond cut down to its millisecond", async () => {
    const [read] = await database.query(
      `SELECT "createdAt" FROM "${schema}"."NewestFirstPagedRow" WHERE "createdAt" = '2026-11-20 10:00:00.000999+00'`,
    );

    expect((read.createdAt as Date).toISOString()).toBe(
      "2026-11-20T10:00:00.000Z",
    );
  });

  test.each([1, 2, 3, 7, 8, 39, 40, 41, 100, 1000])(
    "%i rows a page: every row of the window once, in the order one read of them all gives",
    async (pageSize: number) => {
      const expected: Array<string> = await allAtOnce();
      const read: Array<string> = [];
      let largestRead: number = 0;

      const given: number = await NewestFirstPages.forEach<PagedRow>({
        pageSize: pageSize,
        readPage: async (
          pageRead: NewestFirstPageRead,
        ): Promise<Array<PagedRow>> => {
          const page: Array<PagedRow> = await readPage(pageRead);
          largestRead = Math.max(largestRead, page.length);
          return page;
        },
        onPage: async (page: Array<PagedRow>): Promise<void> => {
          expect(page.length).toBeLessThanOrEqual(pageSize);
          read.push(
            ...page.map((row: PagedRow): string => {
              return row._id;
            }),
          );
        },
      });

      expect(expected).toHaveLength(6 + 300 + 40);
      expect(read).toEqual(expected);
      expect(given).toBe(expected.length);
      // A page, and at most the rows of one millisecond read already.
      expect(largestRead).toBeLessThanOrEqual(pageSize + 40);
    },
  );
});
