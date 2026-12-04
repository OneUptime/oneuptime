import ObjectID from "Common/Types/ObjectID";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import NetworkFlow from "Common/Models/AnalyticsModels/NetworkFlow";
import NetworkTrafficUsage from "Common/Models/AnalyticsModels/NetworkTrafficUsage";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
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
 * RoundTtlToDayOnNetworkTrafficTables against a real ClickHouse.
 *
 * The unit suite pins the statements. This one shows what they do. It
 * builds the flow table and the table of the traffic controllers report
 * the way an existing install has them - the models' own columns and keys,
 * with the TTL they had before, kept to the second - writes days of rows
 * into them, runs the migration, and follows what ClickHouse does with the
 * parts:
 *
 *   - the migration rewrites nothing: no mutation, the same parts with the
 *     same TTL bounds, and the TTL now the one a fresh install creates;
 *   - a part written before it keeps its old bounds until its first TTL
 *     merge, which applies the rounded TTL: flows whose 30 days ended
 *     earlier today stay until midnight;
 *   - a part written after it expires a day's flows at once: a day of them
 *     is dropped without a rewrite, a day that also holds flows that
 *     arrived after its midnight is merged once, writing only those, flows
 *     stamped ahead of the clock that received them expire with the day they
 *     are partitioned on, and flows from a clock days behind still count
 *     their days from when they arrived;
 *   - a flow is never deleted before its 30 days are up, nor a controller's
 *     traffic before its 31.
 *
 * TTL merges are paced by merge_with_ttl_timeout (4 hours by default); the
 * tables here set it to 1 second. The CI server is a single node without a
 * cluster, so ON CLUSTER is left out of the statements and the tables are
 * plain MergeTree, as the models declare - the local table names and the TTL
 * are the migration's own. (That materialize_ttl_after_modify = 0 rides
 * along with the ON CLUSTER task was checked on the repo's cluster of one,
 * Clickhouse/config.d/cluster.xml, for RoundTtlToDayOnMixedRetentionTables:
 * no mutation is queued.)
 *
 * The rounded TTL turns on midnight, so the suite does not start in the
 * last minutes of a day: it waits for the next one to begin instead.
 *
 * The App Test workflow provides the ClickHouse server; the guard at the
 * bottom fails the run there if it ever goes missing. Locally:
 *
 *   docker run -d --rm -p 18124:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18124 \
 *     npx jest Tests/Workers/DataMigrations/RoundTtlToDayOnNetworkTrafficTablesClickhouse.test.ts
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
import RoundTtlToDayOnNetworkTrafficTables from "../../../FeatureSet/Workers/DataMigrations/RoundTtlToDayOnNetworkTrafficTables";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(240000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `round_network_ttl_test_${process.pid}_${Date.now()}`;

const FLOW_TABLE: string = getStorageTableName(new NetworkFlow().tableName);
const USAGE_TABLE: string = getStorageTableName(
  new NetworkTrafficUsage().tableName,
);
const ALL_TABLES: Array<string> = [FLOW_TABLE, USAGE_TABLE];

// The TTLs the tables had before the migration...
const OLD_FLOW_TTL: string = "toDateTime(ingestedAt) + INTERVAL 30 DAY DELETE";
const OLD_USAGE_TTL: string =
  "toDateTime(windowStartAt) + INTERVAL 31 DAY DELETE";
// ...as ClickHouse shows them (DELETE is the default action).
const OLD_FLOW_TTL_AS_SHOWN: string =
  "toDateTime(ingestedAt) + toIntervalDay(30)";
const OLD_USAGE_TTL_AS_SHOWN: string =
  "toDateTime(windowStartAt) + toIntervalDay(31)";

// What a fresh install creates: the same tables from the models as they are.
const FRESH_SUFFIX: string = "AsCreatedFresh";

const TODAY: string = "toStartOfDay(now())";
const TOMORROW: string = `(${TODAY} + INTERVAL 1 DAY)`;
const SECONDS_INTO_TODAY: string = `dateDiff('second', ${TODAY}, now())`;

/*
 * The suite needs its rows to keep the same "today" from start to end, so
 * it does not start in a day's first two minutes (a minute of flows whose
 * days ended today has to be over already) or its last five.
 */
const SECONDS_AFTER_MIDNIGHT: number = 120;
const SUITE_BUDGET_SECONDS: number = 300;

const ROWS: number = 200;
// Every tenth flow of a day is the odd one out: late, or stamped ahead.
const ODD_EVERY: number = 10;
const ODD_ROWS: number = ROWS / ODD_EVERY;

const POLL_INTERVAL_MS: number = 500;
const WAIT_LIMIT_MS: number = 120000;

// Long enough for merge_with_ttl_timeout = 1 to have come round several times.
const SETTLE_MS: number = 5000;

const projectId: string = ObjectID.generate().toString();

/*
 * A day of rows in a partition of its own, written by a single INSERT so
 * it is one part, as a day's rows are once merged. `daysAgo` is the day
 * before today the partition is for. In SQL, `number` counts the day's rows
 * and `day` is the start of the partition's day; a flow's ingestedAt can
 * use its flowStartAt.
 */
interface Day {
  table: string;
  name: string;
  daysAgo: number;
  // NetworkFlow: flowStartAt, then ingestedAt. NetworkTrafficUsage: windowStartAt.
  times: Array<string>;
  // A networkDeviceId (flows) or connectionId (usage) only this day's rows have.
  key: string;
}

function flowDay(data: {
  name: string;
  daysAgo: number;
  flowStartAt: string;
  ingestedAt: string;
}): Day {
  return {
    table: FLOW_TABLE,
    name: data.name,
    daysAgo: data.daysAgo,
    times: [data.flowStartAt, data.ingestedAt],
    key: ObjectID.generate().toString(),
  };
}

function usageDay(data: {
  name: string;
  daysAgo: number;
  windowStartAt: string;
}): Day {
  return {
    table: USAGE_TABLE,
    name: data.name,
    daysAgo: data.daysAgo,
    times: [data.windowStartAt],
    key: ObjectID.generate().toString(),
  };
}

// Spread over the whole day.
const ACROSS_THE_DAY: string = `day + toIntervalSecond(intDiv(number * 86399, ${ROWS}))`;

/*
 * From midnight to an hour from now (in the day's last hour, its last
 * second), so the part always holds a row still ahead of now: a part whose
 * rows have all passed their old TTL is dropped whole by the bounds it was
 * written with, which is not the rewrite these days are here to show.
 */
const MIDNIGHT_TO_AN_HOUR_FROM_NOW: string = `day + toIntervalSecond(intDiv(number * least(${SECONDS_INTO_TODAY} + 3600, 86399), ${ROWS - 1}))`;

// Written before the migration, under the old TTL.

// Arrived 33 days ago: gone either way.
const FLOWS_EXPIRED: Day = flowDay({
  name: "flows that expired days ago",
  daysAgo: 33,
  flowStartAt: "day + INTERVAL 12 HOUR + toIntervalSecond(number)",
  ingestedAt: "flowStartAt + INTERVAL 2 SECOND",
});

/*
 * Arrived 30 days ago, from midnight on: under the old TTL each would go at
 * the next TTL merge once its 30 days were up, the rest of the day through
 * further ones; under the rounded one none of them goes before midnight.
 */
const FLOWS_EXPIRING_TODAY: Day = flowDay({
  name: "flows whose 30 days end today",
  daysAgo: 30,
  flowStartAt: MIDNIGHT_TO_AN_HOUR_FROM_NOW,
  ingestedAt: "flowStartAt",
});

// Arrived 28 days ago: nothing is due on it at all.
const FLOWS_EXPIRING_LATER: Day = flowDay({
  name: "flows with two days left",
  daysAgo: 28,
  flowStartAt: "day + INTERVAL 12 HOUR + toIntervalSecond(number)",
  ingestedAt: "flowStartAt + INTERVAL 2 SECOND",
});

// A controller's windows, 31 days old from midnight to an hour from now.
const USAGE_EXPIRING_TODAY: Day = usageDay({
  name: "windows whose 31 days end today",
  daysAgo: 31,
  windowStartAt: MIDNIGHT_TO_AN_HOUR_FROM_NOW,
});

const BEFORE_THE_MIGRATION: Array<Day> = [
  FLOWS_EXPIRED,
  FLOWS_EXPIRING_TODAY,
  FLOWS_EXPIRING_LATER,
  USAGE_EXPIRING_TODAY,
];

// Written after the migration, under the rounded TTL.

// A day of flows that arrived 32 days ago: expired yesterday, a part drop.
const ONE_DAY_EXPIRED: Day = flowDay({
  name: "a day of flows, expired",
  daysAgo: 32,
  flowStartAt: ACROSS_THE_DAY,
  ingestedAt: "flowStartAt",
});

/*
 * A day of flows that arrived 31 days ago, expired at midnight, and every
 * tenth started in its last minute but arrived five minutes after it: it
 * has a day to go. One merge, which writes only those.
 */
const LATE_FLOWS: Day = flowDay({
  name: "a day with flows that arrived after its midnight",
  daysAgo: 31,
  flowStartAt: `if(number % ${ODD_EVERY} = 0, day + INTERVAL 1439 MINUTE + toIntervalSecond(number % 60), ${ACROSS_THE_DAY})`,
  ingestedAt: `if(number % ${ODD_EVERY} = 0, day + INTERVAL 1 DAY + INTERVAL 5 MINUTE, flowStartAt)`,
});

/*
 * Flows from a device whose clock is four days behind: they started, by
 * that clock, 34 days ago, and arrived 30 days ago, before now. Kept on the
 * time they started, they would have been deleted four days ago; on the
 * time they arrived, the old TTL would have deleted them by now, and the
 * rounded one keeps them until midnight.
 */
const CLOCK_BEHIND: Day = flowDay({
  name: "flows from a clock four days behind",
  daysAgo: 34,
  flowStartAt: "day + INTERVAL 12 HOUR + toIntervalSecond(number)",
  ingestedAt: `day + INTERVAL 4 DAY + toIntervalSecond(intDiv(number * (${SECONDS_INTO_TODAY} - 1), ${ROWS}))`,
});

/*
 * Flows that arrived at noon 29 days ago, and every tenth stamped 30
 * seconds into that day by a device clock 40 seconds ahead of the one that
 * received it the evening before. Rounded on when they arrived alone, those
 * few would expire at midnight tonight, a day before the rest of their
 * partition, and cost it a rewrite; lined up with their partition's day,
 * the day expires as one.
 */
const STAMPED_AHEAD: Day = flowDay({
  name: "flows stamped ahead of the clock that received them",
  daysAgo: 29,
  flowStartAt: `if(number % ${ODD_EVERY} = 0, day + INTERVAL 30 SECOND, day + INTERVAL 12 HOUR + toIntervalSecond(number))`,
  ingestedAt: `if(number % ${ODD_EVERY} = 0, day - INTERVAL 10 SECOND, flowStartAt + INTERVAL 2 SECOND)`,
});

// A controller's windows of 32 days ago: expired at midnight, a part drop.
const USAGE_EXPIRED: Day = usageDay({
  name: "a day of windows, expired",
  daysAgo: 32,
  windowStartAt: ACROSS_THE_DAY,
});

const AFTER_THE_MIGRATION: Array<Day> = [
  ONE_DAY_EXPIRED,
  LATE_FLOWS,
  CLOCK_BEHIND,
  STAMPED_AHEAD,
  USAGE_EXPIRED,
];

type ModelType = { new (): AnalyticsBaseModel };

interface Part {
  name: string;
  rows: number;
  ttlMin: string;
  ttlMax: string;
}

interface TtlMerges {
  deletes: number;
  drops: number;
  // Rows written by the TTL delete merges.
  written: number;
}

integration("RoundTtlToDayOnNetworkTrafficTables against ClickHouse", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  let original:
    | Pick<
        typeof MetricService,
        | "database"
        | "databaseClient"
        | "migrationDatabase"
        | "migrationDatabaseClient"
      >
    | undefined;

  // Parts per day, as the migration found them.
  let partsBefore: Map<string, Array<Part>>;

  async function rows<T>(query: string): Promise<Array<T>> {
    const result: Awaited<ReturnType<ClickhouseClient["query"]>> =
      await client.query({ query: query, format: "JSONEachRow" });

    return (await result.json()) as Array<T>;
  }

  async function value(query: string): Promise<number> {
    const result: Array<{ v: string | number }> = await rows<{
      v: string | number;
    }>(`SELECT toUInt32(${query}) AS v`);

    return Number(result[0]?.v);
  }

  // The column that tells a day's rows apart.
  function keyColumnOf(d: Day): string {
    return d.table === FLOW_TABLE ? "networkDeviceId" : "connectionId";
  }

  // Rows of a day.
  async function rowsOf(d: Day, where: string = "1"): Promise<number> {
    return value(
      `(SELECT count() FROM ${database}.${d.table} WHERE ${keyColumnOf(d)} = '${d.key}' AND (${where}))`,
    );
  }

  // The partition that holds a day's rows.
  async function partitionOf(d: Day): Promise<string> {
    const result: Array<{ partition: string }> = await rows<{
      partition: string;
    }>(
      `SELECT toString(toYYYYMMDD(${TODAY} - toIntervalDay(${d.daysAgo}))) AS partition`,
    );

    return result[0]!.partition;
  }

  async function partsOf(d: Day): Promise<Array<Part>> {
    return rows<Part>(
      `SELECT name, toUInt32(rows) AS rows, toString(delete_ttl_info_min) AS ttlMin, toString(delete_ttl_info_max) AS ttlMax
      FROM system.parts
      WHERE database = '${database}' AND table = '${d.table}' AND active AND partition_id = '${await partitionOf(d)}'
      ORDER BY name`,
    );
  }

  async function ttlMergesOf(d: Day): Promise<TtlMerges> {
    await client.command({ query: "SYSTEM FLUSH LOGS" });

    /*
     * A part TTL drops whole is a TTLDropMerge on 26.7. ClickHouse 24.8 has
     * no such reason, and lists it as a TTLDeleteMerge that writes no row.
     */
    const result: Array<TtlMerges> = await rows<TtlMerges>(
      `SELECT toUInt32(countIf(toString(merge_reason) = 'TTLDeleteMerge' AND rows > 0)) AS deletes,
        toUInt32(countIf(toString(merge_reason) = 'TTLDropMerge' OR (toString(merge_reason) = 'TTLDeleteMerge' AND rows = 0))) AS drops,
        toUInt32(sumIf(rows, toString(merge_reason) = 'TTLDeleteMerge')) AS written
      FROM system.part_log
      WHERE database = '${database}' AND table = '${d.table}' AND event_type = 'MergeParts'
        AND partition_id = '${await partitionOf(d)}'`,
    );

    return result[0]!;
  }

  // Whether every part of a day expires at the instant given, and only then.
  async function expiresAt(d: Day, instant: string): Promise<boolean> {
    const parts: Array<Part> = await partsOf(d);

    if (parts.length === 0) {
      return false;
    }

    for (const part of parts) {
      if (
        (await value(
          `toDateTime('${part.ttlMin}') = ${instant} AND toDateTime('${part.ttlMax}') = ${instant}`,
        )) !== 1
      ) {
        return false;
      }
    }

    return true;
  }

  async function mutationCount(): Promise<number> {
    return value(
      `(SELECT count() FROM system.mutations WHERE database = '${database}')`,
    );
  }

  async function mutatedParts(): Promise<number> {
    await client.command({ query: "SYSTEM FLUSH LOGS" });

    return value(
      `(SELECT count() FROM system.part_log WHERE database = '${database}' AND toString(event_type) IN ('MutatePart', 'MutatePartStart'))`,
    );
  }

  // The TTL clause of a table, as ClickHouse formats it.
  async function ttlOf(table: string): Promise<string> {
    const result: Array<{ query: string }> = await rows<{ query: string }>(
      `SELECT create_table_query AS query FROM system.tables WHERE database = '${database}' AND name = '${table}'`,
    );

    return result[0]?.query.match(/ TTL (.*) SETTINGS /)?.[1] || "";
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

  async function sleep(ms: number): Promise<void> {
    await new Promise((resolve: (value: unknown) => void) => {
      setTimeout(resolve, ms);
    });
  }

  // A local table built from the model's own columns and keys, with the TTL given.
  async function createLocalTable(data: {
    modelType: ModelType;
    ttl: string;
    tableName: string;
  }): Promise<void> {
    const model: AnalyticsBaseModel = new data.modelType();
    const generator: StatementGenerator<AnalyticsBaseModel> =
      new StatementGenerator<AnalyticsBaseModel>({
        modelType: data.modelType,
        database: clickhouse,
      });

    const columns: Statement = generator.toColumnsCreateStatement(
      model.tableColumns,
    );

    const settings: string = [model.tableSettings, "merge_with_ttl_timeout = 1"]
      .filter(Boolean)
      .join(", ");

    await client.command({
      query: `CREATE TABLE ${database}.${data.tableName} (${columns.query}) ENGINE = ${model.tableEngine} PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")}) TTL ${data.ttl} SETTINGS ${settings}`,
      query_params: columns.query_params,
    });
  }

  async function write(days: Array<Day>): Promise<void> {
    for (const d of days) {
      const dayStart: string = `(${TODAY} - toIntervalDay(${d.daysAgo}))`;

      if (d.table === FLOW_TABLE) {
        await client.command({
          query: `INSERT INTO ${database}.${FLOW_TABLE} (projectId, networkDeviceId, flowStartAt, flowEndAt, ingestedAt, octets, packets)
          SELECT '${projectId}', '${d.key}',
            toDateTime64(${d.times[0]}, 9) AS flowStartAt, flowStartAt,
            toDateTime64(${d.times[1]}, 9), 1500, 1
          FROM (SELECT number, ${dayStart} AS day FROM numbers(${ROWS}))`,
        });
      } else {
        await client.command({
          query: `INSERT INTO ${database}.${USAGE_TABLE} (projectId, networkDeviceId, connectionId, kind, windowStartAt, windowEndAt, ingestedAt, sentOctets)
          SELECT '${projectId}', '${projectId}', '${d.key}', 'uplink',
            toDateTime64(${d.times[0]}, 9) AS windowStartAt, windowStartAt + INTERVAL 5 MINUTE,
            now64(9), 1500
          FROM (SELECT number, ${dayStart} AS day FROM numbers(${ROWS}))`,
        });
      }
    }
  }

  beforeAll(
    async (): Promise<void> => {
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

      // Do not straddle midnight: wait for the next day to begin if it is near.
      const secondsIntoToday: number = await value(SECONDS_INTO_TODAY);

      if (secondsIntoToday < SECONDS_AFTER_MIDNIGHT) {
        await sleep((SECONDS_AFTER_MIDNIGHT - secondsIntoToday) * 1000);
      } else if (secondsIntoToday > 86400 - SUITE_BUDGET_SECONDS) {
        await sleep((86400 - secondsIntoToday + SECONDS_AFTER_MIDNIGHT) * 1000);
      }

      // As an install created before the migration has them...
      await createLocalTable({
        modelType: NetworkFlow,
        ttl: OLD_FLOW_TTL,
        tableName: FLOW_TABLE,
      });
      await createLocalTable({
        modelType: NetworkTrafficUsage,
        ttl: OLD_USAGE_TTL,
        tableName: USAGE_TABLE,
      });

      // ...and as a fresh install creates them now.
      for (const modelType of [NetworkFlow, NetworkTrafficUsage]) {
        await createLocalTable({
          modelType,
          ttl: new modelType().ttlExpression!,
          tableName: `${getStorageTableName(new modelType().tableName)}${FRESH_SUFFIX}`,
        });
      }

      /*
       * Hold TTL merges until the migration has run, so the parts it finds
       * are the ones written under the old TTL, bounds and all.
       */
      for (const table of ALL_TABLES) {
        await client.command({
          query: `SYSTEM STOP TTL MERGES ${database}.${table}`,
        });
      }

      await write(BEFORE_THE_MIGRATION);

      partsBefore = new Map<string, Array<Part>>();
      for (const d of BEFORE_THE_MIGRATION) {
        partsBefore.set(d.name, await partsOf(d));
      }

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
    },
    240000 + (SUITE_BUDGET_SECONDS + SECONDS_AFTER_MIDNIGHT) * 1000,
  );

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

  test("before it, a day's rows expire across the day, each at its own second", async () => {
    expect(await ttlOf(FLOW_TABLE)).toBe(OLD_FLOW_TTL_AS_SHOWN);
    expect(await ttlOf(USAGE_TABLE)).toBe(OLD_USAGE_TTL_AS_SHOWN);

    for (const d of BEFORE_THE_MIGRATION) {
      const parts: Array<Part> = partsBefore.get(d.name)!;

      expect(parts).toHaveLength(1);
      expect(parts[0]!.rows).toBe(ROWS);
    }

    /*
     * What made ClickHouse rewrite a day every few hours: the day whose
     * rows expire today is due from midnight, and done an hour from now.
     */
    for (const d of [FLOWS_EXPIRING_TODAY, USAGE_EXPIRING_TODAY]) {
      const [part] = partsBefore.get(d.name)!;

      expect(
        await value(
          `toDateTime('${part!.ttlMin}') = ${TODAY} AND toDateTime('${part!.ttlMax}') > now() + INTERVAL 59 MINUTE`,
        ),
      ).toBe(1);
    }
  });

  test("it gives both tables the TTL a fresh install creates, and rewrites nothing doing it", async () => {
    await new RoundTtlToDayOnNetworkTrafficTables().migrate();

    for (const table of ALL_TABLES) {
      const ttl: string = await ttlOf(table);

      expect(ttl).toBe(await ttlOf(`${table}${FRESH_SUFFIX}`));
      expect(ttl).toMatch(/^toStartOfDay\(.*\) \+ toIntervalDay\(1\)$/);
    }

    // Flows are lined up with the day they started; a window is that day.
    expect(await ttlOf(FLOW_TABLE)).toContain(
      "dateDiff('second', ingestedAt, flowStartAt)",
    );
    expect(await ttlOf(USAGE_TABLE)).toBe(
      "toStartOfDay(toDateTime(windowStartAt) + toIntervalDay(31)) + toIntervalDay(1)",
    );

    // No MATERIALIZE TTL was queued, and no part was rewritten...
    expect(await mutationCount()).toBe(0);
    expect(await mutatedParts()).toBe(0);

    // ...so every part is the one it found, with the TTL bounds it had.
    for (const d of BEFORE_THE_MIGRATION) {
      expect(await partsOf(d)).toEqual(partsBefore.get(d.name));
    }
  });

  test("a part written before it is rewritten once, at its first TTL merge, under the rounded TTL", async () => {
    for (const table of ALL_TABLES) {
      await client.command({
        query: `SYSTEM START TTL MERGES ${database}.${table}`,
      });
    }

    await waitFor(
      "the TTL merges of the days written before the migration",
      async (): Promise<boolean> => {
        if ((await rowsOf(FLOWS_EXPIRED)) !== 0) {
          return false;
        }

        for (const d of [FLOWS_EXPIRING_TODAY, USAGE_EXPIRING_TODAY]) {
          const parts: Array<Part> = await partsOf(d);

          if (
            parts.length !== 1 ||
            parts[0]!.name === partsBefore.get(d.name)![0]!.name
          ) {
            return false;
          }
        }

        return true;
      },
    );
    await sleep(SETTLE_MS);

    // Expired days ago: gone, as a whole part.
    expect(await ttlMergesOf(FLOWS_EXPIRED)).toEqual({
      deletes: 0,
      drops: 1,
      written: 0,
    });

    for (const d of [FLOWS_EXPIRING_TODAY, USAGE_EXPIRING_TODAY]) {
      /*
       * Its first TTL merge was due at midnight, under the old bounds. It
       * applied the rounded TTL: every row is still there, the ones the old
       * TTL would have deleted by now included...
       */
      expect(await rowsOf(d)).toBe(ROWS);
      expect(await ttlMergesOf(d)).toEqual({
        deletes: 1,
        drops: 0,
        written: ROWS,
      });

      // ...and it stored the rounded bounds: the whole day goes at midnight.
      expect(await expiresAt(d, TOMORROW)).toBe(true);
    }

    expect(
      await rowsOf(
        FLOWS_EXPIRING_TODAY,
        "toDateTime(ingestedAt) + INTERVAL 30 DAY < now()",
      ),
    ).toBeGreaterThan(0);
    expect(
      await rowsOf(
        USAGE_EXPIRING_TODAY,
        "toDateTime(windowStartAt) + INTERVAL 31 DAY < now()",
      ),
    ).toBeGreaterThan(0);

    // Not due yet: still the part it was, with its old bounds.
    expect(await partsOf(FLOWS_EXPIRING_LATER)).toEqual(
      partsBefore.get(FLOWS_EXPIRING_LATER.name),
    );
    expect(await ttlMergesOf(FLOWS_EXPIRING_LATER)).toEqual({
      deletes: 0,
      drops: 0,
      written: 0,
    });

    expect(await mutationCount()).toBe(0);
  });

  test("a part written after it expires a day of flows at once", async () => {
    await write(AFTER_THE_MIGRATION);

    await waitFor(
      "the TTL merges of the days written after the migration",
      async (): Promise<boolean> => {
        return (
          (await rowsOf(ONE_DAY_EXPIRED)) === 0 &&
          (await rowsOf(USAGE_EXPIRED)) === 0 &&
          (await rowsOf(LATE_FLOWS)) === ODD_ROWS
        );
      },
    );
    await sleep(SETTLE_MS);

    // A day of flows, or of windows, expired: dropped, not rewritten.
    for (const d of [ONE_DAY_EXPIRED, USAGE_EXPIRED]) {
      expect(await ttlMergesOf(d)).toEqual({
        deletes: 0,
        drops: 1,
        written: 0,
      });
    }

    /*
     * Flows that arrived after the day's midnight: one merge, which wrote
     * only them. They go at the next midnight, 30 days after they arrived.
     */
    expect(await ttlMergesOf(LATE_FLOWS)).toEqual({
      deletes: 1,
      drops: 0,
      written: ODD_ROWS,
    });
    expect(
      await rowsOf(
        LATE_FLOWS,
        `toDate(ingestedAt) = ${TODAY} - INTERVAL 30 DAY`,
      ),
    ).toBe(ODD_ROWS);
    expect(await expiresAt(LATE_FLOWS, TOMORROW)).toBe(true);

    /*
     * From a clock four days behind: 34 days after they started by it, and
     * past the 30 days after they arrived that the old TTL kept them, yet
     * on disk until midnight and never merged.
     */
    expect(await rowsOf(CLOCK_BEHIND)).toBe(ROWS);
    expect(
      await rowsOf(
        CLOCK_BEHIND,
        "toDateTime(ingestedAt) + INTERVAL 30 DAY < now()",
      ),
    ).toBe(ROWS);
    expect(await ttlMergesOf(CLOCK_BEHIND)).toEqual({
      deletes: 0,
      drops: 0,
      written: 0,
    });
    expect(await expiresAt(CLOCK_BEHIND, TOMORROW)).toBe(true);

    /*
     * Stamped ahead of the clock that received them: those arrived the day
     * before the rest of their partition, yet the day is one part, due at
     * the midnight after the rest's 30 days.
     */
    expect(await rowsOf(STAMPED_AHEAD)).toBe(ROWS);
    expect(
      await rowsOf(
        STAMPED_AHEAD,
        `toDate(ingestedAt) = ${TODAY} - INTERVAL 30 DAY`,
      ),
    ).toBe(ODD_ROWS);
    expect(await ttlMergesOf(STAMPED_AHEAD)).toEqual({
      deletes: 0,
      drops: 0,
      written: 0,
    });
    expect(await partsOf(STAMPED_AHEAD)).toHaveLength(1);
    expect(await expiresAt(STAMPED_AHEAD, `(${TODAY} + INTERVAL 2 DAY)`)).toBe(
      true,
    );

    expect(await mutationCount()).toBe(0);
  });

  test("a flow is never deleted before its 30 days are up, nor a controller's traffic before its 31", async () => {
    /*
     * Flows that arrived at 00:00:01 and at 23:59:59, and windows that
     * started then, ten days ago, into the fresh tables: one part each,
     * which expires at a single midnight, the first after their days.
     */
    const day: string = `(${TODAY} - INTERVAL 10 DAY)`;
    const flows: string = `${FLOW_TABLE}${FRESH_SUFFIX}`;
    const usage: string = `${USAGE_TABLE}${FRESH_SUFFIX}`;

    await client.command({
      query: `INSERT INTO ${database}.${flows} (projectId, networkDeviceId, flowStartAt, flowEndAt, ingestedAt)
      SELECT '${projectId}', '${projectId}', t, t, t
      FROM (SELECT toDateTime64(arrayJoin([${day} + INTERVAL 1 SECOND, ${day} + INTERVAL 86399 SECOND]), 9) AS t)`,
    });
    await client.command({
      query: `INSERT INTO ${database}.${usage} (projectId, networkDeviceId, connectionId, kind, windowStartAt, windowEndAt, ingestedAt)
      SELECT '${projectId}', '${projectId}', '${projectId}', 'uplink', t, t + INTERVAL 5 MINUTE, now64(9)
      FROM (SELECT toDateTime64(arrayJoin([${day} + INTERVAL 1 SECOND, ${day} + INTERVAL 86399 SECOND]), 9) AS t)`,
    });

    const bounds: (
      table: string,
      column: string,
    ) => Promise<Array<{ shortest: number; longest: number }>> = async (
      table: string,
      column: string,
    ): Promise<Array<{ shortest: number; longest: number }>> => {
      // How long each row is kept, in seconds, by its part's bounds.
      return rows<{ shortest: number; longest: number }>(
        `SELECT toUInt32(min(dateDiff('second', toDateTime(t.${column}), p.ttlMin))) AS shortest,
          toUInt32(max(dateDiff('second', toDateTime(t.${column}), p.ttlMax))) AS longest
        FROM ${database}.${table} AS t
        CROSS JOIN (
          SELECT delete_ttl_info_min AS ttlMin, delete_ttl_info_max AS ttlMax
          FROM system.parts
          WHERE database = '${database}' AND table = '${table}' AND active AND partition_id = toString(toYYYYMMDD(${day}))
        ) AS p
        WHERE toYYYYMMDD(t.${column}) = toYYYYMMDD(${day})`,
      );
    };

    const day30: number = 30 * 86400;
    const day31: number = 31 * 86400;

    // 30 days and a second, and 31 days less a second.
    expect(await bounds(flows, "ingestedAt")).toEqual([
      { shortest: day30 + 1, longest: day31 - 1 },
    ]);
    // 31 days and a second, and 32 days less a second.
    expect(await bounds(usage, "windowStartAt")).toEqual([
      { shortest: day31 + 1, longest: day31 + 86400 - 1 },
    ]);
  });

  test("running it again changes nothing", async () => {
    const ttls: Array<string> = [];
    const parts: Array<Array<Part>> = [];

    for (const table of ALL_TABLES) {
      ttls.push(await ttlOf(table));
    }
    for (const d of [...BEFORE_THE_MIGRATION, ...AFTER_THE_MIGRATION]) {
      parts.push(await partsOf(d));
    }

    await new RoundTtlToDayOnNetworkTrafficTables().migrate();

    const ttlsAfter: Array<string> = [];
    const partsAfter: Array<Array<Part>> = [];

    for (const table of ALL_TABLES) {
      ttlsAfter.push(await ttlOf(table));
    }
    for (const d of [...BEFORE_THE_MIGRATION, ...AFTER_THE_MIGRATION]) {
      partsAfter.push(await partsOf(d));
    }

    expect(ttlsAfter).toEqual(ttls);
    expect(partsAfter).toEqual(parts);
    expect(await mutationCount()).toBe(0);
    expect(await mutatedParts()).toBe(0);
  });

  test("a table that does not exist is skipped, not a failure", async () => {
    await client.command({ query: `DROP TABLE ${database}.${USAGE_TABLE}` });

    await expect(
      new RoundTtlToDayOnNetworkTrafficTables().migrate(),
    ).resolves.toBeUndefined();

    expect(await ttlOf(FLOW_TABLE)).toBe(
      await ttlOf(`${FLOW_TABLE}${FRESH_SUFFIX}`),
    );
  });
});

describe("network TTL ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
