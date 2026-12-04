import RumSession, {
  RUM_SESSION_ID_INDEX_NAME,
} from "Common/Models/AnalyticsModels/RumSession";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * ------------------------------------------------------------------
 * TightenRumSessionIdBloomFilter against a real ClickHouse (#12537).
 *
 * The unit suite pins the statements. This one shows what they do to the
 * session headers table an install already has - built from the model's
 * own columns, keys and skip indexes, with idx_session_id at 1% in place of
 * idx_session_id_v2, as the model declared it before, and three days of
 * sessions written before the upgrade, each day its own part:
 *
 *   - before it runs, a read of a list page's 21 sessions by id keeps about
 *     a fifth of the window's granules: each id lets 1% of the granules
 *     that hold none of them through;
 *   - it adds the new definition beside idx_session_id, exactly as a fresh
 *     table declares it, and queues its build in the background;
 *   - once the build is done, the same read keeps the granules its
 *     sessions are in and hardly any other, and so does the read of one
 *     session: ClickHouse applies idx_session_id first and the new index
 *     to what it kept, so no read keeps more than it did before;
 *   - the reads answer the same, and every row is still there, unchanged;
 *   - running it again reads nothing;
 *   - on a table created with the index (a fresh install) the read keeps
 *     as few granules from the first part on, and a table that does not
 *     exist is skipped.
 *
 * The CI server is a single node without a cluster, so ON CLUSTER is left
 * out of the statements and the table is plain MergeTree - the local table
 * name, the definitions and the MATERIALIZE INDEX are the migration's own.
 * The table uses 256-row granules, so three days of 10,240 sessions span
 * 120 of them.
 *
 * The App Test workflow provides the ClickHouse server; the guard at the
 * bottom fails the run there if it ever goes missing. Locally:
 *
 *   docker run -d --rm -p 18124:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18124 \
 *     npx jest Tests/Workers/DataMigrations/TightenRumSessionIdBloomFilterClickhouse.test.ts
 * ------------------------------------------------------------------
 */

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/AnalyticsDatabase/ClusterConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Utils/AnalyticsDatabase/ClusterConfig",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    onClusterClause: (): string => {
      return "";
    },
  };
});

import MetricService from "Common/Server/Services/MetricService";
import { getStorageTableName } from "Common/Server/Utils/AnalyticsDatabase/ClusterConfig";
import TightenRumSessionIdBloomFilter from "../../../FeatureSet/Workers/DataMigrations/TightenRumSessionIdBloomFilter";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(240000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

// A mutation's command as 26.7 lists it, "(...)"; 24.8 lists it without.
const WRAPPING_PARENTHESES: RegExp = /^\((.*)\)$/;

const database: string = `tighten_session_id_bloom_test_${process.pid}_${Date.now()}`;

const TABLE: string = getStorageTableName(new RumSession().tableName);

// The index each install's headers had before (RumSession, until #12537).
const OLD_INDEX: string = "idx_session_id";
const OLD_DEFINITION: string = `${OLD_INDEX} sessionId TYPE bloom_filter(0.01) GRANULARITY 1`;

const GRANULE_ROWS: number = 256;
const GRANULES_A_DAY: number = 40;
const SESSIONS_A_DAY: number = GRANULE_ROWS * GRANULES_A_DAY;
const DAYS: Array<number> = [2, 1, 0];
const GRANULES: number = DAYS.length * GRANULES_A_DAY;

// A page of the session list: 20 sessions, and one more to tell there are more.
const PAGE_SESSIONS: number = 21;

const PROJECT_ID: string = "6600000000000000000000b1";
const APPLICATION_ID: string = "6600000000000000000000b2";

const POLL_INTERVAL_MS: number = 250;
const WAIT_LIMIT_MS: number = 120000;

// EXPLAIN's count of the granules an index left of those before it.
const GRANULES_LINE: RegExp = /Granules: (\d+)\/(\d+)/;

/*
 * A build reads the sessionId column: 32 hex characters and their length a
 * row. A part that already has the index costs a few bytes a row.
 */
const BYTES_A_ROW_OF_A_BUILD: number = 30;

interface Mutated {
  parts: number;
  rows: number;
  bytes: number;
}

interface IndexGranules {
  kept: number;
  of: number;
}

integration("TightenRumSessionIdBloomFilter against ClickHouse", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  let original: Record<string, unknown> | undefined;

  /*
   * The query condition cache off, so a read's granules are the index's and
   * not an earlier read's - where the server has the cache. ClickHouse 24.8
   * has none, and refuses the setting.
   */
  let conditionCacheOff: Record<string, number> | undefined = undefined;

  async function readSettings(): Promise<Record<string, number>> {
    if (conditionCacheOff === undefined) {
      const result: { json: () => Promise<unknown> } = await client.query({
        query:
          "SELECT count() AS found FROM system.settings WHERE name = 'use_query_condition_cache'",
        format: "JSONEachRow",
      });
      const found: Array<{ found: string | number }> =
        (await result.json()) as Array<{ found: string | number }>;

      conditionCacheOff =
        Number(found[0]?.found) > 0 ? { use_query_condition_cache: 0 } : {};
    }

    return conditionCacheOff;
  }

  async function rows<T>(
    query: string,
    queryParams: Record<string, unknown> = {},
  ): Promise<Array<T>> {
    const result: { json: () => Promise<unknown> } = await client.query({
      query: query,
      query_params: queryParams,
      format: "JSONEachRow",
      clickhouse_settings: await readSettings(),
    });

    return (await result.json()) as Array<T>;
  }

  async function value(query: string): Promise<number> {
    const result: Array<{ v: string | number }> = await rows<{
      v: string | number;
    }>(`SELECT toUInt64(${query}) AS v`);

    return Number(result[0]?.v);
  }

  async function sleep(ms: number): Promise<void> {
    await new Promise((resolve: (value: unknown) => void) => {
      setTimeout(resolve, ms);
    });
  }

  async function waitFor(
    description: string,
    condition: () => Promise<boolean>,
  ): Promise<void> {
    const deadline: number = Date.now() + WAIT_LIMIT_MS;

    while (!(await condition())) {
      if (Date.now() > deadline) {
        throw new Error(`Timed out waiting for ${description}`);
      }

      await sleep(POLL_INTERVAL_MS);
    }
  }

  // The headers table from the model's own columns, keys and skip indexes.
  async function createTable(): Promise<void> {
    const model: RumSession = new RumSession();
    const generator: StatementGenerator<RumSession> =
      new StatementGenerator<RumSession>({
        modelType: RumSession,
        database: clickhouse,
      });
    const columns: Statement = generator.toColumnsCreateStatement(
      model.tableColumns,
    );

    await client.command({
      query: `CREATE TABLE ${database}.${TABLE} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")}) SETTINGS index_granularity = ${GRANULE_ROWS}, index_granularity_bytes = 0`,
      query_params: columns.query_params,
    });
  }

  /*
   * The SQL for a session's id, from the expression for its number in the
   * day: 32 hex characters, as the recorder makes them.
   */
  function sessionIdOf(daysAgo: number, numberExpression: string): string {
    return `lower(hex(MD5(concat('session-${daysAgo}-', toString(${numberExpression})))))`;
  }

  // Days of sessions, one INSERT - so one part - a day, newest last in each.
  async function writeDays(): Promise<void> {
    for (const daysAgo of DAYS) {
      const dayStart: string = `(toStartOfDay(now()) - toIntervalDay(${daysAgo}))`;

      await client.command({
        query: `INSERT INTO ${database}.${TABLE} (projectId, rumApplicationId, primaryEntityId, primaryEntityType, startTime, sessionId, version, endTime, retentionDate, _id, createdAt)
        SELECT '${PROJECT_ID}', '${APPLICATION_ID}', '${APPLICATION_ID}', 'RealUserMonitor',
          toDateTime64(${dayStart} + toIntervalSecond(number * 8), 9) AS sessionStart,
          ${sessionIdOf(daysAgo, "number")}, 1, sessionStart + toIntervalSecond(60),
          now() + INTERVAL 30 DAY, generateUUIDv4(number), now()
        FROM numbers(${SESSIONS_A_DAY})`,
      });
    }
  }

  async function dropAndCreate(asBeforeTheUpgrade: boolean): Promise<void> {
    await client.command({
      query: `DROP TABLE IF EXISTS ${database}.${TABLE} SYNC`,
    });
    await createTable();

    if (asBeforeTheUpgrade) {
      // As an install created before the new index existed has it.
      await client.command({
        query: `ALTER TABLE ${database}.${TABLE} DROP INDEX ${RUM_SESSION_ID_INDEX_NAME}`,
      });
      await client.command({
        query: `ALTER TABLE ${database}.${TABLE} ADD INDEX ${OLD_DEFINITION}`,
      });
    }

    await writeDays();
  }

  async function sessionIdIndexes(): Promise<
    Array<{ name: string; type_full: string; expr: string }>
  > {
    return rows<{ name: string; type_full: string; expr: string }>(
      "SELECT name, type_full, expr FROM system.data_skipping_indices WHERE database = {database:String} AND table = {table:String} AND expr = 'sessionId' ORDER BY name",
      { database: database, table: TABLE },
    );
  }

  // The newest sessions of the window, as a list page's are found.
  async function newestSessionIds(count: number): Promise<Array<string>> {
    const result: Array<{ sessionId: string }> = await rows<{
      sessionId: string;
    }>(
      `SELECT sessionId FROM ${database}.${TABLE} ORDER BY startTime DESC, sessionId DESC LIMIT ${count}`,
    );

    return result.map((row: { sessionId: string }): string => {
      return row.sessionId;
    });
  }

  async function middleSessionId(): Promise<string> {
    const result: Array<{ sessionId: string }> = await rows<{
      sessionId: string;
    }>(
      `SELECT sessionId FROM ${database}.${TABLE} ORDER BY startTime ASC LIMIT 1 OFFSET ${SESSIONS_A_DAY + SESSIONS_A_DAY / 2}`,
    );

    return result[0]!.sessionId;
  }

  /*
   * The WHERE of a read of sessions by id: a list page's narrowed read
   * (#12248) or the player's read of one session's header. Both name the
   * project, and the list its application and window; the key orders by
   * start time, so only a bloom filter of sessionId finds the sessions.
   */
  function byIdsQuery(ids: Array<string>): string {
    return `SELECT sessionId, count() AS versions FROM ${database}.${TABLE} WHERE projectId = '${PROJECT_ID}' AND rumApplicationId = '${APPLICATION_ID}' AND startTime >= toStartOfDay(now()) - toIntervalDay(${DAYS[0]}) AND sessionId IN (${ids
      .map((id: string): string => {
        return `'${id}'`;
      })
      .join(", ")}) GROUP BY sessionId ORDER BY sessionId`;
  }

  // What EXPLAIN says each sessionId index kept of the granules before it.
  async function indexGranules(
    ids: Array<string>,
  ): Promise<Map<string, IndexGranules>> {
    const lines: Array<string> = (
      await rows<{ explain: string }>(`EXPLAIN indexes = 1 ${byIdsQuery(ids)}`)
    ).map((row: { explain: string }): string => {
      return row.explain.trim();
    });

    const kept: Map<string, IndexGranules> = new Map();

    for (const name of [OLD_INDEX, RUM_SESSION_ID_INDEX_NAME]) {
      const at: number = lines.indexOf(`Name: ${name}`);

      if (at < 0) {
        continue;
      }

      for (const line of lines.slice(at + 1, at + 6)) {
        const match: RegExpExecArray | null = GRANULES_LINE.exec(line);

        if (match) {
          kept.set(name, { kept: Number(match[1]), of: Number(match[2]) });
          break;
        }
      }
    }

    return kept;
  }

  // The granules the reads keep in the end: what the last index kept.
  function keptInTheEnd(granules: Map<string, IndexGranules>): number {
    return (
      granules.get(RUM_SESSION_ID_INDEX_NAME)?.kept ??
      granules.get(OLD_INDEX)?.kept ??
      GRANULES
    );
  }

  async function answer(ids: Array<string>): Promise<string> {
    return JSON.stringify(await rows<unknown>(byIdsQuery(ids)));
  }

  // The same read with no skip index at all: what the answer must be.
  async function answerReadWhole(ids: Array<string>): Promise<string> {
    return JSON.stringify(
      await rows<unknown>(`${byIdsQuery(ids)} SETTINGS use_skip_indexes = 0`),
    );
  }

  // A fingerprint of every row, to show the rows are untouched.
  async function fingerprint(): Promise<string> {
    const result: Array<{ f: string }> = await rows<{ f: string }>(
      `SELECT toString(count()) || ':' || toString(sum(cityHash64(sessionId, startTime, version))) AS f FROM ${database}.${TABLE}`,
    );

    return result[0]!.f;
  }

  // The server's clock, to tell this run's mutations from earlier ones.
  async function serverNow(): Promise<string> {
    const result: Array<{ now: string }> = await rows<{ now: string }>(
      "SELECT toString(now64(6)) AS now",
    );

    return result[0]!.now;
  }

  // The parts mutated since `since`, the rows they hold and the bytes read.
  async function mutatedSince(since: string): Promise<Mutated> {
    await client.command({ query: "SYSTEM FLUSH LOGS" });

    const result: Array<{
      parts: string | number;
      rows: string | number;
      bytes: string | number;
    }> = await rows<{
      parts: string | number;
      rows: string | number;
      bytes: string | number;
    }>(
      `SELECT count() AS parts, sum(read_rows) AS rows, sum(read_bytes) AS bytes FROM system.part_log WHERE database = {database:String} AND table = {table:String} AND event_type = 'MutatePart' AND event_time_microseconds >= toDateTime64({since:String}, 6)`,
      { database: database, table: TABLE, since: since },
    );

    return {
      parts: Number(result[0]?.parts || 0),
      rows: Number(result[0]?.rows || 0),
      bytes: Number(result[0]?.bytes || 0),
    };
  }

  function bytesARow(mutation: Mutated): number {
    return mutation.rows === 0 ? 0 : mutation.bytes / mutation.rows;
  }

  async function mutationsDone(): Promise<void> {
    await waitFor("the index build to finish", async (): Promise<boolean> => {
      return (
        (await value(
          `(SELECT count() FROM system.mutations WHERE database = '${database}' AND NOT is_done)`,
        )) === 0
      );
    });
  }

  beforeAll(async (): Promise<void> => {
    const url: URL = new URL(endpoint!);

    if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
      throw new Error(
        "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
      );
    }

    const options: ClickHouseClientConfigOptions = {
      url: `${url.protocol}//${url.host}`,
      username: decodeURIComponent(url.username) || "default",
      password: decodeURIComponent(url.password),
      database: database,
      request_timeout: 60000,
    };

    // connect() creates the database it is pointed at.
    clickhouse = new ClickhouseDatabase(options);
    client = await clickhouse.connect(options);

    original = {
      database: MetricService.database,
      databaseClient: MetricService.databaseClient,
      migrationDatabase: MetricService.migrationDatabase,
      migrationDatabaseClient: MetricService.migrationDatabaseClient,
    };

    MetricService.database = clickhouse;
    MetricService.databaseClient = client;
    MetricService.migrationDatabase = clickhouse;
    MetricService.migrationDatabaseClient = client;
  });

  afterAll(async (): Promise<void> => {
    if (original) {
      Object.assign(MetricService, original);
    }

    if (client) {
      await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
    }

    if (clickhouse) {
      await clickhouse.disconnect();
    }
  });

  describe("on the headers an install had before the upgrade", () => {
    let page: Array<string>;
    let one: Array<string>;
    let pageBefore: number;
    let oneBefore: number;
    let pageAnswer: string;
    let oneAnswer: string;
    let rowsBefore: string;
    let firstRun: string;

    beforeAll(async (): Promise<void> => {
      await dropAndCreate(true);

      page = await newestSessionIds(PAGE_SESSIONS);
      one = [await middleSessionId()];
      pageAnswer = await answerReadWhole(page);
      oneAnswer = await answerReadWhole(one);
      rowsBefore = await fingerprint();
    });

    test("before it runs, only idx_session_id indexes sessionId, and a page's read keeps about a fifth of the granules", async () => {
      expect(await sessionIdIndexes()).toEqual([
        { name: OLD_INDEX, type_full: "bloom_filter(0.01)", expr: "sessionId" },
      ]);
      expect(
        await value(
          `(SELECT count() FROM system.parts WHERE database = '${database}' AND table = '${TABLE}' AND active)`,
        ),
      ).toBe(DAYS.length);

      const granules: Map<string, IndexGranules> = await indexGranules(page);

      expect(granules.get(OLD_INDEX)?.of).toBe(GRANULES);
      // 1 - 0.99^21 of the granules that hold none of them, about 19%.
      pageBefore = keptInTheEnd(granules);
      expect(pageBefore).toBeGreaterThan(GRANULES / 10);

      oneBefore = keptInTheEnd(await indexGranules(one));
      expect(oneBefore).toBeGreaterThanOrEqual(1);

      expect(await answer(page)).toBe(pageAnswer);
      expect(JSON.parse(pageAnswer)).toHaveLength(PAGE_SESSIONS);
      expect(JSON.parse(oneAnswer)).toHaveLength(1);
    });

    test("it adds the definition a fresh table has beside idx_session_id, and queues the build", async () => {
      firstRun = await serverNow();

      await new TightenRumSessionIdBloomFilter().migrate();

      expect(await sessionIdIndexes()).toEqual([
        { name: OLD_INDEX, type_full: "bloom_filter(0.01)", expr: "sessionId" },
        {
          name: RUM_SESSION_ID_INDEX_NAME,
          type_full: "bloom_filter(0.001)",
          expr: "sessionId",
        },
      ]);

      const queued: Array<{ command: string }> = await rows<{
        command: string;
      }>(
        // The setup's DROP INDEX, which made the table as an install had it, is a mutation too.
        "SELECT command FROM system.mutations WHERE database = {database:String} AND table = {table:String} AND command LIKE '%MATERIALIZE%' ORDER BY create_time",
        { database: database, table: TABLE },
      );

      // 26.7 writes a mutation's command in parentheses, 24.8 without them.
      expect(
        queued.map((mutation: { command: string }): string => {
          return mutation.command.replace(WRAPPING_PARENTHESES, "$1");
        }),
      ).toEqual([`MATERIALIZE INDEX ${RUM_SESSION_ID_INDEX_NAME}`]);
    });

    test("once built, a page's read keeps the granules its sessions are in and hardly any other, answering the same", async () => {
      await mutationsDone();

      const build: Mutated = await mutatedSince(firstRun);

      expect(build.parts).toBe(DAYS.length);
      expect(build.rows).toBe(DAYS.length * SESSIONS_A_DAY);
      // It read every row's sessionId to build the index.
      expect(bytesARow(build)).toBeGreaterThan(BYTES_A_ROW_OF_A_BUILD);

      const granules: Map<string, IndexGranules> = await indexGranules(page);

      // idx_session_id first, as before, and the new index over what it kept.
      expect(granules.get(OLD_INDEX)?.kept).toBe(pageBefore);
      expect(granules.get(RUM_SESSION_ID_INDEX_NAME)?.of).toBe(pageBefore);

      /*
       * The 21 newest sessions are the last 21 of the last day: one or two
       * granules. 1 - 0.999^21 of the others is about 2%, two or three of
       * 120.
       */
      const kept: number = keptInTheEnd(granules);

      expect(kept).toBeLessThanOrEqual(5);
      expect(kept).toBeLessThan(pageBefore / 3);
      expect(await answer(page)).toBe(pageAnswer);
    });

    test("the read of one session keeps no more granules than it did, and finds it", async () => {
      expect(keptInTheEnd(await indexGranules(one))).toBeLessThanOrEqual(
        oneBefore,
      );
      expect(await answer(one)).toBe(oneAnswer);
    });

    test("every row is still there, unchanged", async () => {
      expect(await fingerprint()).toBe(rowsBefore);
    });

    test("running it again reads nothing, and adds nothing", async () => {
      const secondRun: string = await serverNow();

      await new TightenRumSessionIdBloomFilter().migrate();
      await mutationsDone();

      expect(bytesARow(await mutatedSince(secondRun))).toBeLessThan(
        BYTES_A_ROW_OF_A_BUILD / 3,
      );
      expect(await sessionIdIndexes()).toHaveLength(2);
      expect(await fingerprint()).toBe(rowsBefore);
      expect(keptInTheEnd(await indexGranules(page))).toBeLessThanOrEqual(5);
    });
  });

  describe("on a table created with the index", () => {
    beforeAll(async (): Promise<void> => {
      await dropAndCreate(false);
    });

    test("a fresh install's headers have the new index alone, a page's read keeps few granules from the first part on, and the migration reads nothing", async () => {
      expect(await sessionIdIndexes()).toEqual([
        {
          name: RUM_SESSION_ID_INDEX_NAME,
          type_full: "bloom_filter(0.001)",
          expr: "sessionId",
        },
      ]);

      const page: Array<string> = await newestSessionIds(PAGE_SESSIONS);
      const granules: Map<string, IndexGranules> = await indexGranules(page);

      expect(granules.get(RUM_SESSION_ID_INDEX_NAME)?.of).toBe(GRANULES);
      expect(keptInTheEnd(granules)).toBeLessThanOrEqual(5);
      expect(await answer(page)).toBe(await answerReadWhole(page));

      const run: string = await serverNow();

      await new TightenRumSessionIdBloomFilter().migrate();
      await mutationsDone();

      expect(bytesARow(await mutatedSince(run))).toBeLessThan(
        BYTES_A_ROW_OF_A_BUILD / 3,
      );
      expect(await sessionIdIndexes()).toHaveLength(1);
    });
  });

  describe("when the table does not exist", () => {
    beforeAll(async (): Promise<void> => {
      await client.command({
        query: `DROP TABLE IF EXISTS ${database}.${TABLE} SYNC`,
      });
    });

    test("it is skipped, and nothing is created", async () => {
      await new TightenRumSessionIdBloomFilter().migrate();

      expect(
        await value(
          `(SELECT count() FROM system.tables WHERE database = '${database}' AND name = '${TABLE}')`,
        ),
      ).toBe(0);
    });
  });
});

describe("TightenRumSessionIdBloomFilter ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
