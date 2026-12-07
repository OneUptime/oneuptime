import Entities from "../../../Models/DatabaseModels/Index";
import UserOnCallShiftReminder from "../../../Models/DatabaseModels/UserOnCallShiftReminder";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import UserOnCallShiftReminderService from "../../../Server/Services/UserOnCallShiftReminderService";
import logger from "../../../Server/Utils/Logger";
import Includes from "../../../Types/BaseDatabase/Includes";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import ObjectID from "../../../Types/ObjectID";
import { getJestSpyOn } from "../../Spy";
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
import { DataSource, Logger, QueryRunner } from "typeorm";

/*
 * findAllBy READS PAST THE LAST ID OF EACH PAGE IN THE ORDER OF THE PRIMARY
 * KEY (#12192), on Postgres.
 *
 * findAllBy reads every row a query matches, LIMIT_MAX (10,000) at a time.
 * By OFFSET, each page reads again, and drops, every row before it: the
 * 50,000 rows here cost 200,000 row visits, and N rows N^2 / 20,000. A read
 * in the order of the primary key alone now reads each page after the
 * first past the last id of the one before.
 *
 * Over 50,000 shift reminders of two projects (and some deleted), through
 * the real service and TypeORM:
 *
 *   - a read in the key's order, either way, returns every row Postgres
 *     orders so, once, in that order; with a filter, a list of ids, a
 *     skip, a limit;
 *   - it issues no OFFSET past the first page, and the pages' LIMITs take
 *     in 50,000 rows, against 200,000 by OFFSET;
 *   - a row written before the place reached, between two pages, moves no
 *     row onto the next page twice, as it does by OFFSET;
 *   - a read in no order, newest first, is as it was: by OFFSET, every row
 *     in the order Postgres gives `createdAt DESC, _id`.
 *
 * Opt in with RUN_POSTGRES_FIND_ALL_BY_KEYSET_TESTS=true against a database
 * the registered migrations have been applied to
 * (FIND_ALL_BY_KEYSET_TEST_DATABASE_HOST, _PORT, _NAME; DATABASE_USERNAME /
 * DATABASE_PASSWORD). The table is copied from public into a schema of its
 * own, every row is synthetic, and the schema is dropped afterwards. CI runs
 * it in .github/workflows/postgres-schema-drift.yaml.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_FIND_ALL_BY_KEYSET_TESTS"] === "true"
    ? describe
    : describe.skip;

// Seeding 50,000 rows and reading them several times takes a while on CI.
jest.setTimeout(10 * 60 * 1000);

const ROW_COUNT: number = 50_000;
const DELETED_ROW_COUNT: number = 10;
// One row in five is the other project's.
const OTHER_PROJECT_EVERY: number = 5;

const TABLE: string = "UserOnCallShiftReminder";

// Statements that open, close or name a transaction, not counted.
const TRANSACTION_CONTROL: RegExp =
  /^\s*(START TRANSACTION|BEGIN|COMMIT|ROLLBACK|SAVEPOINT|RELEASE SAVEPOINT|SET )/i;

// A page of LIMIT_MAX rows; an OFFSET past the first row; the second page's.
const PAGE_LIMIT: RegExp = /\bLIMIT 10000\b/;
const OFFSET_PAST_FIRST_ROW: RegExp = /\bOFFSET [1-9]/;
const OFFSET_OF_SECOND_PAGE: RegExp = /\bOFFSET 10000\b/;

interface Statement {
  query: string;
  parameters: Array<unknown>;
}

// Every statement the DataSource runs while counting is on.
class StatementLog implements Logger {
  public statements: Array<Statement> = [];
  public isCounting: boolean = false;

  public logQuery(
    query: string,
    parameters?: Array<unknown>,
    _queryRunner?: QueryRunner,
  ): void {
    if (this.isCounting && !TRANSACTION_CONTROL.test(query)) {
      this.statements.push({ query, parameters: parameters || [] });
    }
  }

  public logQueryError(): void {}
  public logQuerySlow(): void {}
  public logSchemaBuild(): void {}
  public logMigration(): void {}
  public log(): void {}
}

interface PlanNode {
  "Node Type": string;
  "Actual Rows": number;
  "Actual Loops": number;
  "Rows Removed by Filter"?: number;
  Plans?: Array<PlanNode>;
}

/*
 * What one statement read: the rows its LIMIT took in - the ones OFFSET
 * skips and the ones returned, whatever the plan - and the rows its scans
 * of the table visited.
 */
interface RowsRead {
  takenByLimit: number;
  visitedByScans: number;
  scans: Array<string>;
}

function rowsReadByPlan(plan: PlanNode): RowsRead {
  const read: RowsRead = { takenByLimit: 0, visitedByScans: 0, scans: [] };

  const visit: (node: PlanNode) => void = (node: PlanNode): void => {
    if (node["Node Type"] === "Limit" && node.Plans?.[0]) {
      const input: PlanNode = node.Plans[0];
      read.takenByLimit += input["Actual Rows"] * input["Actual Loops"];
    }

    // A bitmap index scan's rows are read by the heap scan above it.
    if (
      node["Node Type"].endsWith("Scan") &&
      node["Node Type"] !== "Bitmap Index Scan"
    ) {
      read.visitedByScans +=
        (node["Actual Rows"] + (node["Rows Removed by Filter"] || 0)) *
        node["Actual Loops"];
      read.scans.push(node["Node Type"]);
    }

    for (const child of node.Plans || []) {
      visit(child);
    }
  };

  visit(plan);

  return read;
}

function idsOf(rows: Array<UserOnCallShiftReminder>): Array<string> {
  return rows.map((row: UserOnCallShiftReminder): string => {
    return row._id!.toString();
  });
}

describePostgres(
  "findAllBy reads past the last id of each page in the order of the primary key (#12192), on Postgres",
  () => {
    const schema: string = `find_all_by_keyset_${Date.now()}`;
    const statementLog: StatementLog = new StatementLog();
    const projectId: ObjectID = ObjectID.generate();
    const otherProjectId: ObjectID = ObjectID.generate();
    let database: DataSource;

    // The ids Postgres gives, in the order of `orderBy`.
    const idsInOrder: (data: {
      orderBy: string;
      where?: string;
      parameters?: Array<unknown>;
    }) => Promise<Array<string>> = async (data: {
      orderBy: string;
      where?: string;
      parameters?: Array<unknown>;
    }): Promise<Array<string>> => {
      const rows: Array<{ _id: string }> = await database.query(
        `SELECT "_id" FROM "${TABLE}" WHERE "deletedAt" IS NULL ${
          data.where ? `AND ${data.where}` : ""
        } ORDER BY ${data.orderBy}`,
        data.parameters || [],
      );

      return rows.map((row: { _id: string }): string => {
        return row._id;
      });
    };

    // The statements `read` runs, with what it answers.
    const statementsOf: <T>(
      read: () => Promise<T>,
    ) => Promise<{ result: T; statements: Array<Statement> }> = async <T>(
      read: () => Promise<T>,
    ): Promise<{ result: T; statements: Array<Statement> }> => {
      statementLog.statements = [];
      statementLog.isCounting = true;

      try {
        const result: T = await read();
        return { result, statements: [...statementLog.statements] };
      } finally {
        statementLog.isCounting = false;
      }
    };

    // What the statements read, run again under EXPLAIN ANALYZE.
    const rowsReadBy: (
      statements: Array<Statement>,
    ) => Promise<RowsRead> = async (
      statements: Array<Statement>,
    ): Promise<RowsRead> => {
      const total: RowsRead = {
        takenByLimit: 0,
        visitedByScans: 0,
        scans: [],
      };

      for (const statement of statements) {
        const explained: Array<{ "QUERY PLAN": Array<{ Plan: PlanNode }> }> =
          await database.query(
            `EXPLAIN (ANALYZE, FORMAT JSON) ${statement.query}`,
            statement.parameters,
          );
        const read: RowsRead = rowsReadByPlan(
          explained[0]!["QUERY PLAN"][0]!.Plan,
        );

        total.takenByLimit += read.takenByLimit;
        total.visitedByScans += read.visitedByScans;
        total.scans.push(...read.scans);
      }

      return total;
    };

    const readAll: (data?: {
      sort?: Record<string, SortOrder> | undefined;
      query?: Record<string, unknown> | undefined;
      skip?: number | undefined;
      limit?: number | undefined;
    }) => Promise<Array<UserOnCallShiftReminder>> = async (data?: {
      sort?: Record<string, SortOrder> | undefined;
      query?: Record<string, unknown> | undefined;
      skip?: number | undefined;
      limit?: number | undefined;
    }): Promise<Array<UserOnCallShiftReminder>> => {
      return await UserOnCallShiftReminderService.findAllBy({
        query: (data?.query || {}) as never,
        select: {
          _id: true,
          projectId: true,
          userId: true,
          minutesBeforeShift: true,
        },
        ...(data?.sort ? { sort: data.sort as never } : {}),
        ...(data?.skip !== undefined ? { skip: data.skip } : {}),
        ...(data?.limit !== undefined ? { limit: data.limit } : {}),
        props: { isRoot: true },
      });
    };

    // The same read by OFFSET, as findAllBy read every order before.
    const byOffset: () => void = (): void => {
      getJestSpyOn(
        UserOnCallShiftReminderService,
        "getPrimaryKeyOrder",
      ).mockReturnValue(null);
    };

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["FIND_ALL_BY_KEYSET_TEST_DATABASE_HOST"] || "localhost",
        port: Number(
          process.env["FIND_ALL_BY_KEYSET_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["FIND_ALL_BY_KEYSET_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        /*
         * No schema of its own: table names stay unqualified, so the table
         * copied into the test schema is found first.
         */
        synchronize: false,
        logging: ["query"],
        logger: statementLog,
        extra: { options: `-c search_path=${schema},public` },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);
      await database.query(
        `CREATE TABLE "${schema}"."${TABLE}" (LIKE public."${TABLE}" INCLUDING ALL)`,
      );

      /*
       * Random ids, as the service writes them; createdAt to the second, so
       * about fifty rows share each - ties the default order breaks by id.
       */
      await database.query(
        `INSERT INTO "${schema}"."${TABLE}"
           ("_id", "projectId", "userId", "minutesBeforeShift", "createdAt", "updatedAt", "version")
         SELECT gen_random_uuid(),
                CASE WHEN n % ${OTHER_PROJECT_EVERY} = 0 THEN $2::uuid ELSE $1::uuid END,
                gen_random_uuid(),
                15 + n % 100,
                TIMESTAMPTZ '2026-01-01 00:00:00+00' + (n % 997) * INTERVAL '1 second',
                now(),
                1
           FROM generate_series(1, ${ROW_COUNT}) AS n`,
        [projectId.toString(), otherProjectId.toString()],
      );

      // Deleted rows, read by nothing.
      await database.query(
        `INSERT INTO "${schema}"."${TABLE}"
           ("_id", "projectId", "userId", "minutesBeforeShift", "createdAt", "updatedAt", "deletedAt", "version")
         SELECT gen_random_uuid(), $1::uuid, gen_random_uuid(), 60, now(), now(), now(), 1
           FROM generate_series(1, ${DELETED_ROW_COUNT})`,
        [projectId.toString()],
      );

      await database.query(`ANALYZE "${schema}"."${TABLE}"`);
    }, 600000);

    afterAll(async () => {
      jest.restoreAllMocks();

      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    }, 120000);

    beforeEach(() => {
      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database);

      for (const level of ["debug", "info", "warn"] as const) {
        jest.spyOn(logger, level).mockImplementation((() => {
          return undefined;
        }) as never);
      }
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    test("in the key's ascending order: every row, once, in the order Postgres gives", async () => {
      const expected: Array<string> = await idsInOrder({
        orderBy: `"_id" ASC`,
      });

      expect(expected).toHaveLength(ROW_COUNT);

      const rows: Array<UserOnCallShiftReminder> = await readAll({
        sort: { _id: SortOrder.Ascending },
      });

      expect(idsOf(rows)).toEqual(expected);
      expect(rows[0]!.projectId).toBeDefined();
      expect(rows[0]!.minutesBeforeShift).toBeGreaterThanOrEqual(15);
    });

    test("in the key's descending order: every row, once, in the order Postgres gives", async () => {
      const expected: Array<string> = await idsInOrder({
        orderBy: `"_id" DESC`,
      });

      const rows: Array<UserOnCallShiftReminder> = await readAll({
        sort: { _id: SortOrder.Descending },
      });

      expect(idsOf(rows)).toEqual(expected);
    });

    test("no page past the first is read by OFFSET, and the LIMITs take in 50,000 rows - against 200,000 by OFFSET", async () => {
      const keyset: { statements: Array<Statement> } = await statementsOf(
        () => {
          return readAll({ sort: { _id: SortOrder.Ascending } });
        },
      );

      // Five full pages, and one that finds nothing past the last id.
      expect(keyset.statements).toHaveLength(ROW_COUNT / LIMIT_MAX + 1);

      for (const statement of keyset.statements) {
        expect(statement.query).toMatch(PAGE_LIMIT);
        expect(statement.query).not.toMatch(OFFSET_PAST_FIRST_ROW);
      }

      const keysetRead: RowsRead = await rowsReadBy(keyset.statements);

      expect(keysetRead.takenByLimit).toBeLessThanOrEqual(
        ROW_COUNT + LIMIT_MAX,
      );
      expect(keysetRead.takenByLimit).toBe(ROW_COUNT);

      byOffset();

      const offset: { statements: Array<Statement> } = await statementsOf(
        () => {
          return readAll({ sort: { _id: SortOrder.Ascending } });
        },
      );

      expect(
        offset.statements.some((statement: Statement): boolean => {
          return OFFSET_PAST_FIRST_ROW.test(statement.query);
        }),
      ).toBe(true);

      const offsetRead: RowsRead = await rowsReadBy(offset.statements);

      // 10,000 + 20,000 + 30,000 + 40,000 + 50,000, and 50,000 for nothing.
      expect(offsetRead.takenByLimit).toBe(200_000);

      // Postgres reads no more of the table for the keyset than by OFFSET.
      expect(keysetRead.visitedByScans).toBeLessThanOrEqual(
        offsetRead.visitedByScans,
      );
    });

    test("with a filter: every row of the project, once, in the key's order", async () => {
      const expected: Array<string> = await idsInOrder({
        orderBy: `"_id" ASC`,
        where: `"projectId" = $1`,
        parameters: [projectId.toString()],
      });

      expect(expected).toHaveLength(
        ROW_COUNT - ROW_COUNT / OTHER_PROJECT_EVERY,
      );

      const rows: Array<UserOnCallShiftReminder> = await readAll({
        sort: { _id: SortOrder.Ascending },
        query: { projectId: projectId },
      });

      expect(idsOf(rows)).toEqual(expected);
    });

    test("a list of ids the query names is kept on every page", async () => {
      const every: Array<string> = await idsInOrder({ orderBy: `"_id" ASC` });
      // Every other row: more than a page of them, and the rest between.
      const named: Array<string> = every.filter(
        (_id: string, index: number): boolean => {
          return index % 2 === 0;
        },
      );

      expect(named.length).toBeGreaterThan(LIMIT_MAX);

      const rows: Array<UserOnCallShiftReminder> = await readAll({
        sort: { _id: SortOrder.Ascending },
        query: {
          _id: new Includes(
            [...named].reverse().map((id: string): ObjectID => {
              return new ObjectID(id);
            }),
          ),
        },
      });

      expect(idsOf(rows)).toEqual(named);
    });

    test("a skip and a limit: the rows from the skip on, up to the limit, across pages", async () => {
      const expected: Array<string> = await idsInOrder({
        orderBy: `"_id" ASC`,
      });

      const rows: Array<UserOnCallShiftReminder> = await readAll({
        sort: { _id: SortOrder.Ascending },
        skip: 7,
        limit: 25_000,
      });

      expect(idsOf(rows)).toEqual(expected.slice(7, 7 + 25_000));
    });

    test("a row written before the place reached, between two pages, moves no row onto the next page twice - as it does by OFFSET", async () => {
      const readFirst: typeof UserOnCallShiftReminderService.findBy =
        UserOnCallShiftReminderService.findBy.bind(
          UserOnCallShiftReminderService,
        );
      const firstId: string = "00000000-0000-4000-8000-000000000000";

      // After the first page, a row is written that sorts before every other.
      const writeAfterFirstPage: () => void = (): void => {
        let pages: number = 0;

        getJestSpyOn(
          UserOnCallShiftReminderService,
          "findBy",
        ).mockImplementation((async (...args: Parameters<typeof readFirst>) => {
          const page: Array<UserOnCallShiftReminder> = await readFirst(...args);

          if (++pages === 1) {
            await database.query(
              `INSERT INTO "${TABLE}" ("_id", "projectId", "userId", "minutesBeforeShift", "version")
                 VALUES ($1, $2, $3, 60, 1)`,
              [firstId, projectId.toString(), ObjectID.generate().toString()],
            );
          }

          return page;
        }) as never);
      };

      try {
        writeAfterFirstPage();

        const keysetIds: Array<string> = idsOf(
          await readAll({ sort: { _id: SortOrder.Ascending } }),
        );

        expect(new Set(keysetIds).size).toBe(keysetIds.length);
        expect(keysetIds).toHaveLength(ROW_COUNT);

        await database.query(`DELETE FROM "${TABLE}" WHERE "_id" = $1`, [
          firstId,
        ]);
        jest.restoreAllMocks();
        jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
        jest
          .spyOn(PostgresAppInstance, "getDataSource")
          .mockReturnValue(database);

        byOffset();
        writeAfterFirstPage();

        const offsetIds: Array<string> = idsOf(
          await readAll({ sort: { _id: SortOrder.Ascending } }),
        );

        // The last row of the first page is read again as the first of the second.
        expect(offsetIds).toHaveLength(ROW_COUNT + 1);
        expect(new Set(offsetIds).size).toBe(ROW_COUNT);
        expect(offsetIds[LIMIT_MAX]).toBe(offsetIds[LIMIT_MAX - 1]);
      } finally {
        await database.query(`DELETE FROM "${TABLE}" WHERE "_id" = $1`, [
          firstId,
        ]);
      }
    });

    test("a read in no order is as it was: newest first by OFFSET, ties by id, every row once", async () => {
      const expected: Array<string> = await idsInOrder({
        orderBy: `"createdAt" DESC, "_id" ASC`,
      });

      const read: {
        result: Array<UserOnCallShiftReminder>;
        statements: Array<Statement>;
      } = await statementsOf(() => {
        return readAll();
      });

      expect(idsOf(read.result)).toEqual(expected);
      expect(read.statements).toHaveLength(ROW_COUNT / LIMIT_MAX + 1);
      expect(
        read.statements.map((statement: Statement): boolean => {
          return OFFSET_OF_SECOND_PAGE.test(statement.query);
        }),
      ).toContain(true);
    });

    test("a read in another column's order is as it was", async () => {
      const expected: Array<string> = await idsInOrder({
        orderBy: `"minutesBeforeShift" ASC, "_id" ASC`,
      });

      const rows: Array<UserOnCallShiftReminder> = await readAll({
        sort: { minutesBeforeShift: SortOrder.Ascending },
      });

      expect(idsOf(rows)).toEqual(expected);
    });
  },
);
