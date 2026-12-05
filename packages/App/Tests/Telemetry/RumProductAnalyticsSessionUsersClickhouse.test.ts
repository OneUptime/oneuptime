import ObjectID from "Common/Types/ObjectID";
import { JSONObject } from "Common/Types/JSON";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import RumProductAnalyticsEvent from "Common/Models/AnalyticsModels/RumProductAnalyticsEvent";
import Projection from "Common/Types/AnalyticsDatabase/Projection";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import RumProductAnalyticsEventService from "Common/Server/Services/RumProductAnalyticsEventService";
import RumProductAnalyticsEventReadService from "Common/Server/Utils/RumProductAnalytics/RumProductAnalyticsEventReadService";
import {
  ProductAnalyticsErasureFilter,
  buildProductAnalyticsErasureFilters,
  buildProductAnalyticsUserSessionLookup,
} from "Common/Server/Utils/RumProductAnalytics/RumProductAnalyticsErasure";
import AnalyticsTableName from "Common/Types/AnalyticsDatabase/AnalyticsTableName";
import { RumSessionErasureRequestType } from "Common/Models/DatabaseModels/RumSessionErasureRequest";
import { ProductAnalyticsEventKind } from "Common/Types/Rum/ProductAnalyticsEvents";
import {
  ProductAnalyticsEventNameDto,
  ProductAnalyticsEventNamesDto,
  ProductAnalyticsEventRef,
  ProductAnalyticsEventTrendDto,
} from "Common/Types/Rum/ProductAnalyticsEventReads";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * ------------------------------------------------------------------
 * THE USER A SESSION NAMED, FROM THE EVENTS TABLE'S PROJECTION, IN A REAL
 * CLICKHOUSE (issue #12241).
 *
 * A product analytics read folds the sessions of the events it is about,
 * and a session is the person of the user it named at any point - before
 * the event, after it, in the hours padded around the range. The reads used
 * to find that user by reading every row that names one beside the events
 * (`identifiedUserKey != '' OR <event>`), which no key narrows: a read of
 * one rare event went through every event of the application in the
 * window. They read the event's own rows now, and join the user each
 * session named from proj_session_user - a row per application, hour and
 * session.
 *
 * Under both query analyzers, this suite shows that:
 *   1. a table upgraded with parts the projection is not built for yet
 *      reads those parts row by row, to the same answers;
 *   2. once it is built for every part, the reads are answered from it and
 *      read the event's rows and the projection's, not every event;
 *   3. a session that named its user an hour after its event, or in the
 *      hours before the range, is that user's, and a session of another
 *      application never lends its user;
 *   4. through a Distributed table over two shards, as a sharded install
 *      reads, the answers are the same and each shard reads its projection;
 *   5. an erasure's ALTER ... DELETE takes the user out of the projection.
 *
 * The events: 4,000 background sessions of an hour's page views each, two
 * in five naming a user from their tenth page, half of them written before
 * the upgrade and half after; and a handful of sessions that did
 * "Checkout", worked out by hand below. They lie in last month, so the
 * range padded by four hours on each side is in one monthly partition
 * whenever the suite runs. Granules are 1,024 rows, so what a read reads is
 * counted in rows, not rounded up to 8,192 of them.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server, and
 * TEST_CLICKHOUSE_TWO_SHARD_CLUSTER at the cluster of two shards that
 * Fixtures/ClickhouseTwoShardCluster.xml gives it (which also defines this
 * suite's own cluster, product_analytics_session_users_two_shards). From
 * packages/App:
 *
 *   docker run -d --rm --name pa-session-users-ch -p 18125:8123 \
 *     -e CLICKHOUSE_PASSWORD=test \
 *     -v "$(pwd)/Tests/Telemetry/Fixtures/ClickhouseTwoShardCluster.xml:/etc/clickhouse-server/config.d/two-shards.xml" \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18125 \
 *   TEST_CLICKHOUSE_TWO_SHARD_CLUSTER=paged_find_bound_two_shards \
 *     npx jest Tests/Telemetry/RumProductAnalyticsSessionUsersClickhouse.test.ts
 *
 * The App Test workflow provides both; the guard at the bottom fails the
 * run there if either ever goes missing.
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

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

// Set where Fixtures/ClickhouseTwoShardCluster.xml is installed.
const twoShardFixture: string | undefined =
  process.env["TEST_CLICKHOUSE_TWO_SHARD_CLUSTER"];
const TWO_SHARD_CLUSTER: string = "product_analytics_session_users_two_shards";

jest.setTimeout(300000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;
const shardedIntegration: typeof describe.skip =
  endpoint && twoShardFixture ? describe : describe.skip;

const TABLE: string = AnalyticsTableName.RumProductAnalyticsEvent;

const projectId: ObjectID = new ObjectID("6600000000000000000012a1");
const applicationId: ObjectID = new ObjectID("6600000000000000000012a2");
const otherApplicationId: ObjectID = new ObjectID("6600000000000000000012a3");

const MINUTE_MS: number = 60 * 1000;
const HOUR_MS: number = 60 * MINUTE_MS;
const DAY_MS: number = 24 * HOUR_MS;

/*
 * Noon UTC, halfway through last month. The range read is the day before
 * it to the day after.
 */
const today: Date = new Date();
const ANCHOR: number =
  Date.UTC(today.getUTCFullYear(), today.getUTCMonth(), 1) -
  15 * DAY_MS +
  12 * HOUR_MS;
const RANGE_START: number = ANCHOR - DAY_MS;
const RANGE_END: number = ANCHOR + DAY_MS - 1;

const GRANULE_ROWS: number = 1024;
const BACKGROUND_SESSIONS: number = 4000;
const PAGES_PER_BACKGROUND_SESSION: number = 30;
const BACKGROUND_ROWS: number =
  BACKGROUND_SESSIONS * PAGES_PER_BACKGROUND_SESSION;

/*
 * The most a read of "Checkout" reads once the projection is built: a
 * granule of the events in each of at most four parts, and the
 * projection's rows - one per session and hour, so at most two for a
 * background session, which lasts an hour - against the 120,000 events.
 */
const PROJECTION_READ_BOUND: number =
  2 * BACKGROUND_SESSIONS + 4 * GRANULE_ROWS;

/* The users, as identify() keys them: the HMAC's 64 hex digits. */
const ALICE: string = "a".repeat(64);
const BOB: string = "b".repeat(64);
const CAROL: string = "c".repeat(64);

const CHECKOUT: ProductAnalyticsEventRef = {
  kind: ProductAnalyticsEventKind.Custom,
  name: "Checkout",
};
const SIGNED_IN: string = "Signed in";

function sessionOf(label: string): string {
  return label.padEnd(32, "0");
}

/* Did "Checkout" at 12:50, and signed in as Alice at 13:10: an hour later. */
const LATE_SESSION: string = sessionOf("1a7e");
/* Did "Checkout" at 15:10, and signed in as Alice at 15:20. */
const SAME_HOUR_SESSION: string = sessionOf("5a3e");
/* Signed in as Bob two hours before the range, did "Checkout" in it signed out. */
const PADDED_SESSION: string = sessionOf("bad0");
/* Signed in as Bob, then did "Checkout". */
const BOB_SESSION: string = sessionOf("b0b0");
/*
 * Did "Checkout" and named nobody. Another application has a session of the
 * same id that names Bob: were the user read across applications, this
 * session would be Bob's, and "Checkout" would count two people, not three.
 */
const ANONYMOUS_SESSION: string = sessionOf("a404");
/* Did "Checkout" an hour before the range: read for its user, not counted. */
const EARLY_SESSION: string = sessionOf("ea51");

type EventRow = {
  projectId: string;
  rumApplicationId: string;
  kind: string;
  name: string;
  time: string;
  sessionId: string;
  visitorId: string;
  identifiedUserKey: string;
  page: string;
};

function at(time: number): string {
  return new Date(time).toISOString().replace("T", " ").replace("Z", "");
}

function row(data: {
  application?: ObjectID;
  session: string;
  time: number;
  name: string;
  user?: string;
}): EventRow {
  return {
    projectId: projectId.toString(),
    rumApplicationId: (data.application || applicationId).toString(),
    kind: ProductAnalyticsEventKind.Custom,
    name: data.name,
    time: at(data.time),
    sessionId: data.session,
    visitorId: `visitor-${data.session.substring(0, 4)}`,
    identifiedUserKey: data.user || "",
    page: "/checkout",
  };
}

/* Written before the upgrade, with the background sessions. */
const ROWS_BEFORE_THE_PROJECTION: Array<EventRow> = [
  row({
    session: LATE_SESSION,
    time: ANCHOR + 50 * MINUTE_MS,
    name: "Checkout",
  }),
  row({
    session: LATE_SESSION,
    time: ANCHOR + 70 * MINUTE_MS,
    name: SIGNED_IN,
    user: ALICE,
  }),
  row({
    session: SAME_HOUR_SESSION,
    time: ANCHOR + 190 * MINUTE_MS,
    name: "Checkout",
  }),
  row({
    session: SAME_HOUR_SESSION,
    time: ANCHOR + 200 * MINUTE_MS,
    name: SIGNED_IN,
    user: ALICE,
  }),
];

/* Written after it. */
const ROWS_AFTER_THE_PROJECTION: Array<EventRow> = [
  row({
    session: PADDED_SESSION,
    time: RANGE_START - 2 * HOUR_MS,
    name: SIGNED_IN,
    user: BOB,
  }),
  row({
    session: PADDED_SESSION,
    time: RANGE_START + 10 * MINUTE_MS,
    name: "Checkout",
  }),
  row({
    session: BOB_SESSION,
    time: ANCHOR - 5 * HOUR_MS,
    name: SIGNED_IN,
    user: BOB,
  }),
  row({
    session: BOB_SESSION,
    time: ANCHOR - 5 * HOUR_MS + 10 * MINUTE_MS,
    name: "Checkout",
    user: BOB,
  }),
  row({
    session: ANONYMOUS_SESSION,
    time: ANCHOR + 6 * HOUR_MS,
    name: "Checkout",
  }),
  row({
    application: otherApplicationId,
    session: ANONYMOUS_SESSION,
    time: ANCHOR + 6 * HOUR_MS + 10 * MINUTE_MS,
    name: SIGNED_IN,
    user: BOB,
  }),
  row({
    session: EARLY_SESSION,
    time: RANGE_START - 90 * MINUTE_MS,
    name: SIGNED_IN,
    user: CAROL,
  }),
  row({
    session: EARLY_SESSION,
    time: RANGE_START - 60 * MINUTE_MS,
    name: "Checkout",
    user: CAROL,
  }),
];

/*
 * Worked out by hand: "Checkout" in the range is the late, same-hour,
 * padded, Bob's and anonymous sessions' - five events, five sessions - by
 * Alice (two sessions), Bob (two) and the anonymous visitor: three people.
 * "Signed in" in the range is the late, same-hour and Bob's sessions':
 * Alice and Bob.
 */
const CHECKOUTS: number = 5;
const CHECKOUT_PEOPLE: number = 3;
const SIGN_INS: number = 3;
const SIGN_IN_PEOPLE: number = 2;

const SESSION_USER_PROJECTION: Projection = ((): Projection => {
  const found: Projection | undefined =
    new RumProductAnalyticsEvent().projections.find(
      (projection: Projection): boolean => {
        return projection.name === "proj_session_user";
      },
    );

  if (!found) {
    throw new Error("RumProductAnalyticsEvent has no proj_session_user");
  }

  return found;
})();

const range: {
  projectId: ObjectID;
  rumApplicationId: ObjectID;
  startTime: Date;
  endTime: Date;
} = {
  projectId: projectId,
  rumApplicationId: applicationId,
  startTime: new Date(RANGE_START),
  endTime: new Date(RANGE_END),
};

/*
 * The events table as the model creates it, as `table`; without its
 * projection, a table from before the upgrade.
 */
async function createTable(data: {
  client: ClickhouseClient;
  clickhouse: ClickhouseDatabase;
  table: string;
  withProjection: boolean;
}): Promise<void> {
  const model: AnalyticsBaseModel = new RumProductAnalyticsEvent();
  const columns: Statement = new StatementGenerator<AnalyticsBaseModel>({
    modelType: RumProductAnalyticsEvent as unknown as {
      new (): AnalyticsBaseModel;
    },
    database: data.clickhouse,
  }).toColumnsCreateStatement(model.tableColumns);

  const projection: string = `, PROJECTION ${SESSION_USER_PROJECTION.name} (${SESSION_USER_PROJECTION.query})`;

  expect(columns.query).toContain(projection);

  const definition: string = data.withProjection
    ? columns.query
    : columns.query.replace(projection, "");

  await data.client.command({
    query: `CREATE TABLE ${data.table} (${definition}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")}) TTL ${model.ttlExpression} SETTINGS ${model.tableSettings}, index_granularity = ${GRANULE_ROWS}, index_granularity_bytes = 0`,
    query_params: columns.query_params,
  });
}

/* Half of the background sessions' page views, as one insert: the first half or the second. */
async function insertBackground(
  client: ClickhouseClient,
  table: string,
  half: 0 | 1,
): Promise<void> {
  await client.command({
    query: `INSERT INTO ${table} (projectId, rumApplicationId, kind, name, time, sessionId, visitorId, identifiedUserKey, page) SELECT {projectId:String}, {applicationId:String}, 'page', '/feed', toDateTime64({start:String}, 9) + toIntervalMillisecond(intDiv(paS * {spanMs:UInt64}, {sessions:UInt32}) + paE * 120000), lower(hex(MD5(concat('background-', toString(paS))))), concat('background-visitor-', toString(paS)), if(paS % 5 < 2 AND paE >= 10, lower(hex(SHA256(concat('background-user-', toString(paS % 1000))))), ''), '/feed' FROM (SELECT intDiv(number, {pages:UInt32}) AS paS, number % {pages:UInt32} AS paE FROM numbers({first:UInt32}, {rows:UInt32}))`,
    query_params: {
      projectId: projectId.toString(),
      applicationId: applicationId.toString(),
      start: at(RANGE_START),
      // They start across the range, and each lasts an hour.
      spanMs: 2 * DAY_MS - 2 * HOUR_MS,
      sessions: BACKGROUND_SESSIONS,
      pages: PAGES_PER_BACKGROUND_SESSION,
      first: (half * BACKGROUND_ROWS) / 2,
      rows: BACKGROUND_ROWS / 2,
    },
  });
}

async function insertRows(
  client: ClickhouseClient,
  table: string,
  rows: Array<EventRow>,
): Promise<void> {
  await client.insert({
    table: table,
    values: rows,
    format: "JSONEachRow",
  });
}

async function jsonRows(
  client: ClickhouseClient,
  query: string,
  params: Record<string, unknown> = {},
): Promise<Array<JSONObject>> {
  const result: { json: () => Promise<unknown> } = await client.query({
    query: query,
    query_params: params,
    format: "JSON",
  });

  return ((await result.json()) as { data: Array<JSONObject> }).data;
}

/* The trend of "Checkout" over the range. */
function checkoutTrend(): Promise<ProductAnalyticsEventTrendDto> {
  return RumProductAnalyticsEventReadService.getEventTrend({
    ...range,
    event: CHECKOUT,
    filters: [],
    timeZone: "UTC",
  });
}

/* What a read of the events of this suite answers: the hand-worked numbers. */
async function expectTheAnswers(): Promise<void> {
  const trend: ProductAnalyticsEventTrendDto = await checkoutTrend();

  expect({
    events: trend.totalEvents,
    people: trend.totalUsers,
    sessions: trend.totalSessions,
  }).toEqual({
    events: CHECKOUTS,
    people: CHECKOUT_PEOPLE,
    sessions: CHECKOUTS,
  });

  for (const kind of [ProductAnalyticsEventKind.Custom, undefined]) {
    const names: ProductAnalyticsEventNamesDto =
      await RumProductAnalyticsEventReadService.listEventNames({
        ...range,
        kind: kind,
      });

    const counted: Record<string, { events: number; users: number }> = {};

    for (const event of names.events) {
      if (event.kind === ProductAnalyticsEventKind.Custom) {
        counted[event.name] = { events: event.events, users: event.users };
      }
    }

    expect([kind, counted]).toEqual([
      kind,
      {
        Checkout: { events: CHECKOUTS, users: CHECKOUT_PEOPLE },
        [SIGNED_IN]: { events: SIGN_INS, users: SIGN_IN_PEOPLE },
      },
    ]);

    if (!kind) {
      const feed: ProductAnalyticsEventNameDto | undefined = names.events.find(
        (event: ProductAnalyticsEventNameDto): boolean => {
          return event.kind === ProductAnalyticsEventKind.Page;
        },
      );

      expect(feed?.events).toBeGreaterThan(BACKGROUND_ROWS / 2);
    }
  }
}

type RanAgain = {
  rows: Array<JSONObject>;
  rowsRead: number;
  projections: Array<string>;
};

/* Both query analyzers: 1 is the new one (the default), 0 the old one. */
for (const analyzer of [1, 0]) {
  integration(
    `The user a session named, from proj_session_user (analyzer ${analyzer})`,
    () => {
      const database: string = `rum_pa_session_users_${analyzer}_${process.pid}_${Date.now()}`;
      const table: string = `${database}.${TABLE}`;
      let options: ClickHouseClientConfigOptions;
      let clickhouse: ClickhouseDatabase;
      let client: ClickhouseClient;
      let reads: SpyInstance<
        typeof RumProductAnalyticsEventService.executeQuery
      >;
      let runs: number = 0;
      const wired: { database: ClickhouseDatabase; databaseClient: unknown } =
        RumProductAnalyticsEventService as unknown as {
          database: ClickhouseDatabase;
          databaseClient: unknown;
        };
      const original: {
        database: ClickhouseDatabase;
        databaseClient: unknown;
      } = {
        database: wired.database,
        databaseClient: wired.databaseClient,
      };

      function wire(to: ClickhouseDatabase, toClient: ClickhouseClient): void {
        wired.database = to;
        wired.databaseClient = toClient;
      }

      /* The last statement a read folded its sessions with. */
      function lastFold(): Statement {
        const folds: Array<Statement> = reads.mock.calls
          .map(
            (
              call: Parameters<
                typeof RumProductAnalyticsEventService.executeQuery
              >,
            ): Statement | string => {
              return call[0];
            },
          )
          .filter((statement: Statement | string): statement is Statement => {
            return (
              typeof statement !== "string" &&
              statement.query.includes("paUserSessionId")
            );
          });

        expect(folds.length).toBeGreaterThan(0);

        return folds[folds.length - 1]!;
      }

      /*
       * The statement run again under a query id of its own, and what
       * system.query_log says it read: the rows the read was sent read,
       * shards included, and every projection any part of it used.
       */
      async function runAgain(
        statement: Statement,
        through: ClickhouseClient,
        settings: Record<string, number> = {},
      ): Promise<RanAgain> {
        runs++;
        const queryId: string = `${database}_${runs}`;
        const result: { json: () => Promise<unknown> } = await through.query({
          query: statement.query,
          query_params: statement.query_params,
          query_id: queryId,
          format: "JSON",
          clickhouse_settings: settings as never,
        });
        const rows: Array<JSONObject> = (
          (await result.json()) as { data: Array<JSONObject> }
        ).data;

        /*
         * A query is logged as it finishes, which can be a moment after its
         * answer arrived, and a shard's own query on its own: read the log
         * until it holds the read and two reads of it agree.
         */
        let logged: JSONObject | undefined = undefined;

        for (let attempt: number = 0; attempt < 40; attempt++) {
          await client.command({ query: "SYSTEM FLUSH LOGS" });

          const found: JSONObject | undefined = (
            await jsonRows(
              client,
              "SELECT toUInt64(sumIf(read_rows, is_initial_query)) AS paRowsRead, arraySort(arrayDistinct(groupArrayArray(projections))) AS paProjections, toUInt64(countIf(is_initial_query)) AS paInitial, toUInt64(count()) AS paQueries FROM system.query_log WHERE type = 'QueryFinish' AND initial_query_id = {queryId:String}",
              { queryId: queryId },
            )
          )[0];
          const settled: boolean =
            Number(found?.["paInitial"]) === 1 &&
            Number(found?.["paQueries"]) === Number(logged?.["paQueries"]);

          logged = found;

          if (settled) {
            break;
          }

          await new Promise<void>((resolve: () => void): void => {
            setTimeout(resolve, 250);
          });
        }

        expect(Number(logged?.["paInitial"])).toBe(1);

        return {
          rows: rows,
          rowsRead: Number(logged!["paRowsRead"]),
          projections: logged!["paProjections"] as Array<string>,
        };
      }

      /* The sessions of the application whose user is `user`, read from the projection alone. */
      async function sessionsNamedFromTheProjection(
        user: string,
      ): Promise<Array<string>> {
        const rows: Array<JSONObject> = await jsonRows(
          client,
          `SELECT sessionId AS paSession, max(identifiedUserKey) AS paUser FROM ${table} WHERE projectId = {projectId:String} AND rumApplicationId = {applicationId:String} GROUP BY sessionId HAVING paUser = {user:String} ORDER BY paSession SETTINGS force_optimize_projection_name = '${SESSION_USER_PROJECTION.name}'`,
          {
            projectId: projectId.toString(),
            applicationId: applicationId.toString(),
            user: user,
          },
        );

        return rows.map((found: JSONObject): string => {
          return String(found["paSession"]);
        });
      }

      /*
       * The table's parts that hold rows, and how many of them have the
       * projection. A mutation that deletes every row of a part leaves it
       * empty, with nothing to build a projection from, until it is
       * cleaned up.
       */
      async function partsOf(
        of: string,
      ): Promise<{ parts: number; withProjection: number }> {
        const [databaseName, tableName]: Array<string> = of.split(".");
        const rows: Array<JSONObject> = await jsonRows(
          client,
          "SELECT toUInt64((SELECT count() FROM system.parts WHERE database = {database:String} AND table = {table:String} AND active AND rows > 0)) AS paParts, toUInt64((SELECT count() FROM system.projection_parts WHERE database = {database:String} AND table = {table:String} AND name = {projection:String} AND active AND parent_rows > 0)) AS paWithProjection",
          {
            database: databaseName,
            table: tableName,
            projection: SESSION_USER_PROJECTION.name,
          },
        );

        return {
          parts: Number(rows[0]!["paParts"]),
          withProjection: Number(rows[0]!["paWithProjection"]),
        };
      }

      beforeAll(async (): Promise<void> => {
        const url: URL = new URL(endpoint!);

        if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
          throw new Error(
            "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
          );
        }

        options = {
          url: `${url.protocol}//${url.host}`,
          username: decodeURIComponent(url.username) || "default",
          password: decodeURIComponent(url.password),
          request_timeout: 120000,
          clickhouse_settings: {
            enable_analyzer: analyzer === 1 ? 1 : 0,
          } as unknown as NonNullable<
            ClickHouseClientConfigOptions["clickhouse_settings"]
          >,
        };

        const admin: ClickhouseDatabase = new ClickhouseDatabase(options);
        const adminClient: ClickhouseClient = await admin.connect(options);

        await adminClient.command({ query: `CREATE DATABASE ${database}` });
        await admin.disconnect();

        const testOptions: ClickHouseClientConfigOptions = {
          ...options,
          database: database,
        };

        clickhouse = new ClickhouseDatabase(testOptions);
        client = await clickhouse.connect(testOptions);

        /*
         * The upgrade: a table from before it, its parts kept apart; then
         * the projection added, as boot schema-sync adds it
         * (TableManegement.reconcileProjections), and an insert after.
         */
        await createTable({
          client: client,
          clickhouse: clickhouse,
          table: table,
          withProjection: false,
        });
        await client.command({ query: `SYSTEM STOP MERGES ${table}` });
        await insertBackground(client, table, 0);
        await insertRows(client, table, ROWS_BEFORE_THE_PROJECTION);
        await client.command({
          query: `ALTER TABLE ${table} ADD PROJECTION IF NOT EXISTS ${SESSION_USER_PROJECTION.name} (${SESSION_USER_PROJECTION.query})`,
        });
        await insertBackground(client, table, 1);
        await insertRows(client, table, ROWS_AFTER_THE_PROJECTION);

        wire(clickhouse, client);
        reads = jest.spyOn(RumProductAnalyticsEventService, "executeQuery");
      });

      afterAll(async (): Promise<void> => {
        reads?.mockRestore();
        wired.database = original.database;
        wired.databaseClient = original.databaseClient;

        if (client) {
          await client.command({
            query: `DROP DATABASE IF EXISTS ${database}`,
          });
        }

        if (clickhouse) {
          await clickhouse.disconnect();
        }
      });

      test("the analyzer setting took", async () => {
        const rows: Array<JSONObject> = await jsonRows(
          client,
          "SELECT getSetting('enable_analyzer') AS paValue",
        );

        expect(Number(rows[0]!["paValue"])).toBe(analyzer);
      });

      test("the upgrade: the parts written before the projection have none, the parts after have it", async () => {
        expect(await partsOf(table)).toEqual({ parts: 4, withProjection: 2 });
      });

      test("a part the projection is not built for yet is read row by row, to the same answers", async () => {
        await expectTheAnswers();
        await checkoutTrend();

        const fold: Statement = lastFold();
        const read: RanAgain = await runAgain(fold, client);
        const withoutProjections: RanAgain = await runAgain(fold, client, {
          optimize_use_projections: 0,
        });

        // The parts written after the upgrade are answered from it.
        expect(read.projections).toEqual([
          `${table}.${SESSION_USER_PROJECTION.name}`,
        ]);
        /*
         * The background sessions written before it are read row by row,
         * and those written after it are not.
         */
        expect(read.rowsRead).toBeGreaterThanOrEqual(BACKGROUND_ROWS / 2);
        expect(read.rowsRead).toBeLessThan((BACKGROUND_ROWS * 3) / 4);
        expect(withoutProjections.rowsRead).toBeGreaterThanOrEqual(
          BACKGROUND_ROWS,
        );
        expect(read.rows).toEqual(withoutProjections.rows);
      });

      describe("once the projection is built for every part", () => {
        beforeAll(async (): Promise<void> => {
          // A mutation runs where merges do.
          await client.command({ query: `SYSTEM START MERGES ${table}` });
          // As boot schema-sync queues it; waited for here.
          await client.command({
            query: `ALTER TABLE ${table} MATERIALIZE PROJECTION ${SESSION_USER_PROJECTION.name}`,
            clickhouse_settings: { mutations_sync: "2" },
          });
        });

        test("every part has it", async () => {
          const parts: { parts: number; withProjection: number } =
            await partsOf(table);

          expect(parts.parts).toBeGreaterThan(0);
          expect(parts.withProjection).toBe(parts.parts);
        });

        test("the reads answer the same", async () => {
          await expectTheAnswers();
        });

        test("a read of one event reads its rows and the projection's, not every event of the application", async () => {
          for (const read of [
            checkoutTrend,
            (): Promise<unknown> => {
              return RumProductAnalyticsEventReadService.listEventNames({
                ...range,
                kind: ProductAnalyticsEventKind.Custom,
              });
            },
          ]) {
            await read();

            const fold: Statement = lastFold();
            const answered: RanAgain = await runAgain(fold, client);
            const withoutProjections: RanAgain = await runAgain(fold, client, {
              optimize_use_projections: 0,
            });

            expect(answered.projections).toEqual([
              `${table}.${SESSION_USER_PROJECTION.name}`,
            ]);
            expect(answered.rowsRead).toBeLessThanOrEqual(
              PROJECTION_READ_BOUND,
            );
            /*
             * Without the projection the users read goes through every
             * event of the application in the hours: what every read did.
             */
            expect(withoutProjections.rowsRead).toBeGreaterThanOrEqual(
              BACKGROUND_ROWS,
            );
            expect(answered.rows).toEqual(withoutProjections.rows);
          }
        });

        test("EXPLAIN: the events are read by the key's kind and name, and the users from proj_session_user", async () => {
          await checkoutTrend();

          const fold: Statement = lastFold();
          const result: { text: () => Promise<string> } = await client.query({
            query: `EXPLAIN indexes = 1 ${fold.query}`,
            query_params: fold.query_params,
            format: "TabSeparatedRaw",
          });
          const plan: string = await result.text();

          // The events' read, up to the plan's next read.
          const eventsStart: number = plan.indexOf(
            `ReadFromMergeTree (${table})`,
          );

          expect(eventsStart).toBeGreaterThanOrEqual(0);

          const nextRead: number = plan.indexOf(
            "ReadFromMergeTree",
            eventsStart + 1,
          );
          const eventsRead: string = plan.substring(
            eventsStart,
            nextRead > eventsStart ? nextRead : plan.length,
          );
          const keyCondition: RegExpMatchArray | null = eventsRead
            .substring(eventsRead.indexOf("PrimaryKey"))
            .match(/Condition: (.*)/);

          expect(keyCondition).not.toBeNull();
          expect(keyCondition![1]).toContain("(kind in ['custom', 'custom'])");
          expect(keyCondition![1]).toContain(
            "(name in ['Checkout', 'Checkout'])",
          );
          expect(plan).toContain(
            `ReadFromMergeTree (${SESSION_USER_PROJECTION.name})`,
          );
        });

        test("the projection names a session's user in every hour of the session, and only its own application's", async () => {
          expect(await sessionsNamedFromTheProjection(ALICE)).toEqual(
            [LATE_SESSION, SAME_HOUR_SESSION].sort(),
          );
          // Not the anonymous session: its namesake in the other application named Bob.
          expect(await sessionsNamedFromTheProjection(BOB)).toEqual(
            [BOB_SESSION, PADDED_SESSION].sort(),
          );

          const hours: Array<JSONObject> = await jsonRows(
            client,
            `SELECT toUInt64(count()) AS paHours FROM (SELECT toStartOfHour(time) AS paHour, max(identifiedUserKey) AS paUser FROM ${table} WHERE projectId = {projectId:String} AND rumApplicationId = {applicationId:String} AND sessionId = {sessionId:String} GROUP BY paHour) SETTINGS force_optimize_projection_name = '${SESSION_USER_PROJECTION.name}'`,
            {
              projectId: projectId.toString(),
              applicationId: applicationId.toString(),
              sessionId: LATE_SESSION,
            },
          );

          // 12:50 named nobody and 13:10 named Alice: two rows, joined to one user.
          expect(Number(hours[0]!["paHours"])).toBe(2);
        });

        shardedIntegration("through two shards", () => {
          let shardDatabases: Array<string> = [];
          let sharded: ClickhouseDatabase | undefined;
          let shardedClient: ClickhouseClient | undefined;

          beforeAll(async (): Promise<void> => {
            // The cluster comes from a config file the server reads a moment after it lands.
            for (let attempt: number = 0; attempt < 120; attempt++) {
              shardDatabases = (
                await jsonRows(
                  client,
                  "SELECT default_database AS paName FROM system.clusters WHERE cluster = {cluster:String} ORDER BY shard_num",
                  { cluster: TWO_SHARD_CLUSTER },
                )
              ).map((shard: JSONObject): string => {
                return String(shard["paName"]);
              });

              if (shardDatabases.length > 0) {
                break;
              }

              await new Promise<void>((resolve: () => void): void => {
                setTimeout(resolve, 500);
              });
            }

            expect(shardDatabases).toHaveLength(2);
            expect(new Set(shardDatabases).size).toBe(2);
            expect(shardDatabases).not.toContain("");

            for (const [shard, shardDatabase] of shardDatabases.entries()) {
              await client.command({
                query: `DROP DATABASE IF EXISTS ${shardDatabase}`,
              });
              await client.command({
                query: `CREATE DATABASE ${shardDatabase}`,
              });
              await createTable({
                client: client,
                clickhouse: clickhouse,
                table: `${shardDatabase}.${TABLE}Local`,
                withProjection: true,
              });
              // The rows the sharding key sends to this shard.
              await client.command({
                query: `INSERT INTO ${shardDatabase}.${TABLE}Local SELECT * FROM ${table} WHERE cityHash64(projectId, sessionId) % 2 = ${shard}`,
              });
            }

            // This node's shard database holds the Distributed table the reads read.
            const shardedOptions: ClickHouseClientConfigOptions = {
              ...options,
              database: shardDatabases[0]!,
            };

            sharded = new ClickhouseDatabase(shardedOptions);
            shardedClient = await sharded.connect(shardedOptions);

            await client.command({
              query: `CREATE TABLE ${shardDatabases[0]!}.${TABLE} AS ${shardDatabases[0]!}.${TABLE}Local ENGINE = Distributed('${TWO_SHARD_CLUSTER}', '', '${TABLE}Local', ${new RumProductAnalyticsEvent().shardingKey})`,
            });

            wire(sharded, shardedClient);
          });

          afterAll(async (): Promise<void> => {
            wire(clickhouse, client);

            for (const shardDatabase of shardDatabases) {
              await client.command({
                query: `DROP DATABASE IF EXISTS ${shardDatabase}`,
              });
            }

            if (sharded) {
              await sharded.disconnect();
            }
          });

          test("each shard holds some of the sessions", async () => {
            for (const shardDatabase of shardDatabases) {
              const rows: Array<JSONObject> = await jsonRows(
                client,
                `SELECT toUInt64(uniqExact(sessionId)) AS paSessions FROM ${shardDatabase}.${TABLE}Local`,
              );

              expect(Number(rows[0]!["paSessions"])).toBeGreaterThan(
                BACKGROUND_SESSIONS / 4,
              );
            }
          });

          test("the reads answer the same, and each shard answers its users from its projection", async () => {
            await expectTheAnswers();
            await checkoutTrend();

            const answered: RanAgain = await runAgain(
              lastFold(),
              shardedClient!,
            );

            expect(answered.projections).toEqual(
              shardDatabases
                .map((shardDatabase: string): string => {
                  return `${shardDatabase}.${TABLE}Local.${SESSION_USER_PROJECTION.name}`;
                })
                .sort(),
            );
            expect(answered.rowsRead).toBeLessThanOrEqual(
              PROJECTION_READ_BOUND,
            );
          });
        });

        describe("an erasure", () => {
          test("its ALTER ... DELETE takes the user out of the projection, and out of the reads", async () => {
            const lookupStatement: Statement =
              buildProductAnalyticsUserSessionLookup({
                databaseName: database,
                projectId: projectId,
                identifiedUserKey: ALICE,
                limit: 10000,
                tableName: AnalyticsTableName.RumProductAnalyticsEvent,
              });
            const lookup: Array<JSONObject> = await jsonRows(
              client,
              lookupStatement.query,
              lookupStatement.query_params,
            );
            const aliceSessions: Array<string> = lookup
              .map((found: JSONObject): string => {
                return String(found["paSessionId"]);
              })
              .sort();

            expect(aliceSessions).toEqual(
              [LATE_SESSION, SAME_HOUR_SESSION].sort(),
            );

            const filters: Array<ProductAnalyticsErasureFilter> =
              buildProductAnalyticsErasureFilters({
                projectId: projectId,
                requestType: RumSessionErasureRequestType.ByIdentifiedUserKey,
                targetValue: ALICE,
                sessionIds: aliceSessions,
              }).filter((filter: ProductAnalyticsErasureFilter): boolean => {
                return (
                  filter.tableName ===
                  AnalyticsTableName.RumProductAnalyticsEvent
                );
              });

            expect(filters.length).toBeGreaterThan(0);

            for (const filter of filters) {
              // The job's mutation, on this suite's table, which has no storage table of its own.
              await client.command({
                query: `ALTER TABLE ${table} DELETE WHERE ${filter.where.query}`,
                query_params: filter.where.query_params,
                clickhouse_settings: { mutations_sync: "2" },
              });
            }

            expect(await sessionsNamedFromTheProjection(ALICE)).toEqual([]);
            expect(await sessionsNamedFromTheProjection(BOB)).toEqual(
              [BOB_SESSION, PADDED_SESSION].sort(),
            );

            // The parts the mutation wrote have it, rebuilt from the rows they kept.
            const parts: { parts: number; withProjection: number } =
              await partsOf(table);

            expect(parts.withProjection).toBe(parts.parts);

            const trend: ProductAnalyticsEventTrendDto = await checkoutTrend();

            // Bob's two sessions and the anonymous one.
            expect({
              events: trend.totalEvents,
              people: trend.totalUsers,
            }).toEqual({ events: 3, people: 2 });
          });
        });
      });
    },
  );
}

describe("Product analytics session users ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI, on one shard and on two", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
      expect(twoShardFixture).toBeTruthy();
    }
  });
});
