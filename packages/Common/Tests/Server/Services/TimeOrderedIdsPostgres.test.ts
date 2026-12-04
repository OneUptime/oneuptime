import Entities from "../../../Models/DatabaseModels/Index";
import Label from "../../../Models/DatabaseModels/Label";
import MonitorFeed, {
  MonitorFeedEventType,
} from "../../../Models/DatabaseModels/MonitorFeed";
import MonitorStatusTimeline from "../../../Models/DatabaseModels/MonitorStatusTimeline";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import AlertFeedService from "../../../Server/Services/AlertFeedService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import MonitorFeedService from "../../../Server/Services/MonitorFeedService";
import QueryHelper from "../../../Server/Types/Database/QueryHelper";
import logger from "../../../Server/Utils/Logger";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { Blue500 } from "../../../Types/BrandColors";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import ObjectID from "../../../Types/ObjectID";
import { getJestSpyOn } from "../../Spy";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";
import { DataSource, Logger as QueryLogger } from "typeorm";

/*
 * TIME-ORDERED IDS ON REAL TABLES (#12216).
 *
 * New rows of a feed, a timeline or a log take time-ordered ids (UUIDv7,
 * @TimeOrderedIds). Rows already written keep their random ones, and a row
 * inserted by SQL that names no id still takes the column's random default.
 * Here, against copies of the migrated tables:
 *   - a feed entry created through its service takes a time-ordered id in
 *     the INSERT itself, with no read of the row before it (save() reads a
 *     row first when it is handed one with an id);
 *   - a timeline row saved by TypeORM takes one, and a row given an id
 *     keeps it;
 *   - a row of an unmarked table still takes the column's random default;
 *   - the feed entries of alerts that moved together are inserted by one
 *     statement, each with its own time-ordered id;
 *   - time-ordered ids follow the order rows were inserted in;
 *   - a table holding both kinds is read, counted, sorted, walked by id
 *     and purged by age exactly as one holding either kind alone.
 *
 * Opt in with RUN_POSTGRES_TIME_ORDERED_IDS_TESTS=true against a database
 * the registered migrations have been applied to, e.g.
 *
 *   RUN_POSTGRES_TIME_ORDERED_IDS_TESTS=true \
 *   TIME_ORDERED_IDS_TEST_DATABASE_HOST=127.0.0.1 \
 *   TIME_ORDERED_IDS_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Services/TimeOrderedIdsPostgres.test.ts
 *
 * CI runs it in .github/workflows/postgres-schema-drift.yaml. Only the
 * tables' definitions are copied from public, into a uniquely named schema
 * that is dropped afterwards, and search_path holds only that schema, so a
 * write cannot reach another table. Every row is synthetic.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_TIME_ORDERED_IDS_TESTS"] === "true"
    ? describe
    : describe.skip;

const TABLES: Array<string> = [
  "MonitorFeed",
  "AlertFeed",
  "MonitorStatusTimeline",
  "Label",
];

const TIME_ORDERED_ID: RegExp =
  /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
const RANDOM_ID: RegExp =
  /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;

const PROJECT_ID: ObjectID = ObjectID.generate();
const MONITOR_ID: ObjectID = ObjectID.generate();
const STATUS_ID: ObjectID = ObjectID.generate();

// The millisecond a time-ordered id was made in: its first 48 bits.
function millisecondOf(id: string): number {
  return parseInt(id.replace(/-/g, "").slice(0, 12), 16);
}

// Returns once Date.now() has moved on, so the next id is a later one.
function nextMillisecond(): void {
  const now: number = Date.now();

  while (Date.now() === now) {
    // a millisecond at most
  }
}

interface Statement {
  sql: string;
  parameters: Array<unknown>;
}

describePostgres("time-ordered ids on real tables, on Postgres", () => {
  const schema: string = `time_ordered_ids_${ObjectID.generate()
    .toString()
    .replace(/-/g, "")}`;

  let database: DataSource;

  // The statements sent while a count runs (counted), or null.
  let statements: Array<Statement> | null = null;

  const queryCounter: QueryLogger = {
    logQuery: (sql: string, parameters?: Array<unknown>): void => {
      statements?.push({ sql, parameters: parameters || [] });
    },
    logQueryError: (): void => {
      return undefined;
    },
    logQuerySlow: (): void => {
      return undefined;
    },
    logSchemaBuild: (): void => {
      return undefined;
    },
    logMigration: (): void => {
      return undefined;
    },
    log: (): void => {
      return undefined;
    },
  };

  const query: (sql: string, parameters?: Array<unknown>) => Promise<any> = (
    sql: string,
    parameters?: Array<unknown>,
  ): Promise<any> => {
    return database.query(sql, parameters);
  };

  // What a call sent, statement by statement.
  const counted: <T>(
    work: () => Promise<T>,
  ) => Promise<{ result: T; statements: Array<Statement> }> = async <T>(
    work: () => Promise<T>,
  ): Promise<{ result: T; statements: Array<Statement> }> => {
    const sent: Array<Statement> = [];
    statements = sent;

    try {
      return { result: await work(), statements: sent };
    } finally {
      statements = null;
    }
  };

  const idsOf: (
    table: string,
    order?: string,
  ) => Promise<Array<string>> = async (
    table: string,
    order: string = '"_id"',
  ): Promise<Array<string>> => {
    const rows: Array<{ _id: string }> = await query(
      `SELECT "_id"::text AS "_id" FROM "${schema}"."${table}" ORDER BY ${order}`,
    );

    return rows.map((row: { _id: string }): string => {
      return row._id;
    });
  };

  const newFeed: (index: number) => MonitorFeed = (
    index: number,
  ): MonitorFeed => {
    const feed: MonitorFeed = new MonitorFeed();
    feed.projectId = PROJECT_ID;
    feed.monitorId = MONITOR_ID;
    feed.monitorFeedEventType = MonitorFeedEventType.MonitorStatusChanged;
    feed.feedInfoInMarkdown = `Change ${index}`;
    feed.displayColor = Blue500;
    return feed;
  };

  const newTimeline: () => MonitorStatusTimeline =
    (): MonitorStatusTimeline => {
      const timeline: MonitorStatusTimeline = new MonitorStatusTimeline();
      timeline.projectId = PROJECT_ID;
      timeline.monitorId = MONITOR_ID;
      timeline.monitorStatusId = STATUS_ID;
      timeline.startsAt = new Date();
      return timeline;
    };

  // A row written as rows were before: by SQL naming no id, so the default's.
  const insertFeedBySql: (index: number) => Promise<string> = async (
    index: number,
  ): Promise<string> => {
    const rows: Array<{ _id: string }> = await query(
      `INSERT INTO "${schema}"."MonitorFeed" ("projectId", "monitorId", "monitorFeedEventType", "feedInfoInMarkdown", "displayColor", "version")
       VALUES ($1, $2, $3, $4, '#3b82f6', 1) RETURNING "_id"::text AS "_id"`,
      [
        PROJECT_ID.toString(),
        MONITOR_ID.toString(),
        MonitorFeedEventType.MonitorStatusChanged,
        `Change ${index}`,
      ],
    );

    return rows[0]!._id;
  };

  // A table as TypeORM names it: in the test's schema, or bare.
  const tableIn: (table: string) => string = (table: string): string => {
    return `(?:"${schema}"\\.)?"${table}"`;
  };

  const inserts: (sent: Array<Statement>, table: string) => Array<Statement> = (
    sent: Array<Statement>,
    table: string,
  ): Array<Statement> => {
    const insert: RegExp = new RegExp(`^\\s*INSERT INTO ${tableIn(table)}`);

    return sent.filter((statement: Statement): boolean => {
      return insert.test(statement.sql);
    });
  };

  const readsOf: (sent: Array<Statement>, table: string) => Array<Statement> = (
    sent: Array<Statement>,
    table: string,
  ): Array<Statement> => {
    const read: RegExp = new RegExp(
      `^\\s*SELECT\\b[\\s\\S]*\\bFROM ${tableIn(table)}`,
    );

    return sent.filter((statement: Statement): boolean => {
      return read.test(statement.sql);
    });
  };

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host: process.env["TIME_ORDERED_IDS_TEST_DATABASE_HOST"] || "localhost",
      port: Number(
        process.env["TIME_ORDERED_IDS_TEST_DATABASE_PORT"] || "5400",
      ),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["TIME_ORDERED_IDS_TEST_DATABASE_NAME"] ||
        process.env["DATABASE_NAME"] ||
        "oneuptimedb",
      entities: Entities,
      schema,
      synchronize: false,
      extra: { options: `-c search_path=${schema}` },
      logger: queryCounter,
    });
    await database.initialize();

    await query(`CREATE SCHEMA "${schema}"`);

    /*
     * Each table as migrated, its uuid_generate_v4() default and its indexes
     * included, without the foreign keys: its rows name records by any id.
     */
    for (const table of TABLES) {
      await query(
        `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
      );
    }

    const currentSchema: Array<{ current_schema: string }> = await query(
      "SELECT current_schema()",
    );
    expect(currentSchema[0]?.current_schema).toBe(schema);
  }, 120_000);

  afterAll(async () => {
    if (database?.isInitialized) {
      await query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
      await database.destroy();
    }
  });

  let errors: Array<unknown> = [];

  beforeEach(async () => {
    for (const table of TABLES) {
      await query(`DELETE FROM "${schema}"."${table}"`);
    }

    getJestSpyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    getJestSpyOn(PostgresAppInstance, "getDataSource").mockReturnValue(
      database,
    );

    for (const silenced of ["debug", "info", "warn"]) {
      getJestSpyOn(logger, silenced).mockImplementation((): void => {
        return undefined;
      });
    }

    // A feed entry that cannot be written is only logged: each test reads it.
    errors = [];
    getJestSpyOn(logger, "error").mockImplementation((error: unknown): void => {
      errors.push(error);
    });

    // No realtime server or workflow runs here.
    for (const service of [MonitorFeedService, AlertFeedService] as Array<
      DatabaseService<any>
    >) {
      getJestSpyOn(service, "onTriggerRealtime").mockResolvedValue(undefined);
      getJestSpyOn(service, "onTriggerWorkflow").mockResolvedValue(undefined);
    }

    getJestSpyOn(AlertFeedService, "getWorkflowEventsOfRows").mockResolvedValue(
      new Map(),
    );
    getJestSpyOn(
      AlertFeedService,
      "triggerWorkflowAfterWrite",
    ).mockResolvedValue(undefined);
  });

  test("a feed entry created through its service takes a time-ordered id in the INSERT itself, with no read of the row before it", async () => {
    const before: number = Date.now();

    const { statements: sent } = await counted(async () => {
      await MonitorFeedService.createMonitorFeedItem({
        projectId: PROJECT_ID,
        monitorId: MONITOR_ID,
        monitorFeedEventType: MonitorFeedEventType.MonitorStatusChanged,
        feedInfoInMarkdown: "Monitor went **Offline**",
      });
    });

    const after: number = Date.now();

    expect(errors).toEqual([]);

    const ids: Array<string> = await idsOf("MonitorFeed");
    expect(ids).toHaveLength(1);
    expect(ids[0]).toMatch(TIME_ORDERED_ID);
    expect(millisecondOf(ids[0]!)).toBeGreaterThanOrEqual(before);
    expect(millisecondOf(ids[0]!)).toBeLessThanOrEqual(after);

    // One INSERT, sent with the id, and no read of MonitorFeed at all.
    const insertsSent: Array<Statement> = inserts(sent, "MonitorFeed");
    expect(insertsSent).toHaveLength(1);
    expect(insertsSent[0]!.parameters).toContain(ids[0]);
    expect(readsOf(sent, "MonitorFeed")).toEqual([]);
  });

  test("save() reads a row first when handed one with an id: why the id is stamped during the insert", async () => {
    const stampedDuring: { statements: Array<Statement> } = await counted(
      async () => {
        return await database.getRepository(MonitorFeed).save(newFeed(1));
      },
    );

    const given: MonitorFeed = newFeed(2);
    given._id = ObjectID.generateTimeOrdered().toString();
    const givenBefore: { statements: Array<Statement> } = await counted(
      async () => {
        return await database.getRepository(MonitorFeed).save(given);
      },
    );

    expect(readsOf(stampedDuring.statements, "MonitorFeed")).toEqual([]);
    expect(inserts(stampedDuring.statements, "MonitorFeed")).toHaveLength(1);
    expect(readsOf(givenBefore.statements, "MonitorFeed")).toHaveLength(1);
    expect(inserts(givenBefore.statements, "MonitorFeed")).toHaveLength(1);

    const ids: Array<string> = await idsOf("MonitorFeed");
    expect(ids).toHaveLength(2);
    expect(ids).toContain(given._id);

    for (const id of ids) {
      expect(id).toMatch(TIME_ORDERED_ID);
    }
  });

  test("a timeline row saved by TypeORM takes a time-ordered id, which the saved entity carries", async () => {
    const saved: MonitorStatusTimeline = await database
      .getRepository(MonitorStatusTimeline)
      .save(newTimeline());

    expect(saved._id).toMatch(TIME_ORDERED_ID);
    expect(await idsOf("MonitorStatusTimeline")).toEqual([saved._id]);

    const found: MonitorStatusTimeline | null = await database
      .getRepository(MonitorStatusTimeline)
      .findOneBy({ _id: saved._id! });
    expect(found?.monitorStatusId?.toString()).toBe(STATUS_ID.toString());
  });

  test("a row given an id keeps it, a random one included", async () => {
    const given: string = ObjectID.generate().toString();
    const timeline: MonitorStatusTimeline = newTimeline();
    timeline._id = given;

    await database.getRepository(MonitorStatusTimeline).save(timeline);

    expect(given).toMatch(RANDOM_ID);
    expect(await idsOf("MonitorStatusTimeline")).toEqual([given]);
  });

  test("an unmarked table's row still takes the column's random default", async () => {
    const label: Label = new Label();
    label.projectId = PROJECT_ID;
    label.name = "Production";
    label.slug = "production";
    label.color = Blue500;

    const { result: saved, statements: sent } = await counted(async () => {
      return await database.getRepository(Label).save(label);
    });

    expect(saved._id).toMatch(RANDOM_ID);
    expect(await idsOf("Label")).toEqual([saved._id]);

    // The INSERT left the id to the column's default: no id was sent.
    const insertsSent: Array<Statement> = inserts(sent, "Label");
    expect(insertsSent).toHaveLength(1);
    expect(insertsSent[0]!.sql).toContain("DEFAULT");
    expect(insertsSent[0]!.parameters).not.toContain(saved._id);
  });

  test("the feed entries of 50 alerts that moved together are inserted by one statement, each with its own time-ordered id", async () => {
    const alertIds: Array<ObjectID> = Array.from(
      { length: 50 },
      (): ObjectID => {
        return ObjectID.generate();
      },
    );

    const { statements: sent } = await counted(async () => {
      await AlertFeedService.createStateChangeFeedItems(
        alertIds.map((alertId: ObjectID, index: number) => {
          return {
            alertId,
            projectId: PROJECT_ID,
            feedInfoInMarkdown: `Alert ${index} moved to **Resolved**`,
            postedAt: new Date(),
          };
        }),
      );
    });

    expect(errors).toEqual([]);
    expect(inserts(sent, "AlertFeed")).toHaveLength(1);

    const ids: Array<string> = await idsOf("AlertFeed");
    expect(ids).toHaveLength(50);
    expect(new Set<string>(ids).size).toBe(50);

    for (const id of ids) {
      expect(id).toMatch(TIME_ORDERED_ID);
    }
  });

  test("time-ordered ids follow the order rows were inserted in", async () => {
    const insertedInOrder: Array<string> = [];

    for (let index: number = 0; index < 20; index++) {
      nextMillisecond();
      const saved: MonitorStatusTimeline = await database
        .getRepository(MonitorStatusTimeline)
        .save(newTimeline());
      insertedInOrder.push(saved._id!);
    }

    expect(await idsOf("MonitorStatusTimeline")).toEqual(insertedInOrder);
    expect(
      await idsOf("MonitorStatusTimeline", '"createdAt" ASC, "_id" ASC'),
    ).toEqual(insertedInOrder);
  });

  describe("a table holding both kinds of ids", () => {
    // 120 rows: random ids by SQL, then time-ordered by TypeORM, turn about.
    const fill: () => Promise<{
      random: Array<string>;
      timeOrdered: Array<string>;
      byAge: Array<string>;
    }> = async () => {
      const random: Array<string> = [];
      const timeOrdered: Array<string> = [];
      const byAge: Array<string> = [];

      for (let index: number = 0; index < 120; index++) {
        let id: string;

        if (index % 2 === 0) {
          id = await insertFeedBySql(index);
          random.push(id);
        } else {
          id = (await database.getRepository(MonitorFeed).save(newFeed(index)))
            ._id!;
          timeOrdered.push(id);
        }

        byAge.push(id);

        // Each a minute older than the next: the newest last.
        await query(
          `UPDATE "${schema}"."MonitorFeed" SET "createdAt" = now() - ($2 || ' minutes')::interval WHERE "_id" = $1`,
          [id, String(120 - index)],
        );
      }

      return { random, timeOrdered, byAge };
    };

    test("each row is read by its id, and the count is every row", async () => {
      const { random, timeOrdered } = await fill();

      for (const id of random) {
        expect(id).toMatch(RANDOM_ID);
      }

      for (const id of timeOrdered) {
        expect(id).toMatch(TIME_ORDERED_ID);
      }

      expect(
        (
          await MonitorFeedService.countBy({
            query: {},
            props: { isRoot: true },
          })
        ).toNumber(),
      ).toBe(120);

      for (const id of [...random, ...timeOrdered]) {
        const found: MonitorFeed | null = await MonitorFeedService.findOneById({
          id: new ObjectID(id),
          select: { _id: true, feedInfoInMarkdown: true },
          props: { isRoot: true },
        });

        expect(found?._id).toBe(id);
      }
    });

    test("a list sorted by age comes back in age order, whatever the ids", async () => {
      const { byAge } = await fill();

      const newestFirst: Array<MonitorFeed> = await MonitorFeedService.findBy({
        query: {},
        select: { _id: true },
        sort: { createdAt: SortOrder.Descending },
        limit: LIMIT_MAX,
        skip: 0,
        props: { isRoot: true },
      });

      expect(
        newestFirst.map((row: MonitorFeed): string => {
          return row._id!;
        }),
      ).toEqual([...byAge].reverse());
    });

    test("a walk by id visits every row exactly once", async () => {
      const { byAge } = await fill();
      const visited: Array<string> = [];

      const total: number = await MonitorFeedService.forEachBatchByKeyset({
        query: {},
        select: { _id: true },
        props: { isRoot: true },
        batchSize: 7,
        onBatch: (batch: Array<MonitorFeed>): void => {
          for (const row of batch) {
            visited.push(row._id!);
          }
        },
      });

      expect(total).toBe(120);
      expect(visited).toHaveLength(120);
      expect([...visited].sort()).toEqual([...byAge].sort());
      // In id order, which a walk resumes from.
      expect(visited).toEqual(await idsOf("MonitorFeed"));
    });

    test("a purge by age takes exactly the rows older than its cutoff, of either kind", async () => {
      const { byAge } = await fill();

      // The oldest 50: 25 of each kind.
      const cutoff: Array<{ cutoff: Date }> = await query(
        `SELECT "createdAt" AS "cutoff" FROM "${schema}"."MonitorFeed" WHERE "_id" = $1`,
        [byAge[50]],
      );

      await MonitorFeedService.hardDeleteBy({
        query: { createdAt: QueryHelper.lessThan(cutoff[0]!.cutoff) },
        limit: LIMIT_MAX,
        skip: 0,
        props: { isRoot: true },
      });

      expect(await idsOf("MonitorFeed", '"createdAt" ASC')).toEqual(
        byAge.slice(50),
      );
    });
  });
});
