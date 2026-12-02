import fs from "fs";
import path from "path";
import Log from "Common/Models/AnalyticsModels/Log";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import { LogService } from "Common/Server/Services/LogService";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import {
  FanInInsertTarget,
  FanInSubmitResult,
  FanInWriterOptions,
  TelemetryFanInWriter,
  readFanInWriterOptionsFromEnv,
} from "Common/Server/Utils/Telemetry/TelemetryFanInWriter";
import { JSONObject } from "Common/Types/JSON";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * ------------------------------------------------------------------
 * THE LOW-VOLUME TELEMETRY TYPES' INSERTS MERGE ACROSS JOBS (#11545).
 *
 * Profiles, syslog, fluent logs, security events and Kubernetes cost used
 * to run each job in a scope that gave its fan-in submissions a token of
 * their own, and so an INSERT each. Since #11536 no async insert carries a
 * token, so they merge across jobs as traces, logs and metrics do. Through
 * the real TelemetryFanInWriter and LogService.insertJsonRows - where
 * syslog and fluent logs go - into a Distributed LogItemV3 built from the
 * model, this holds that:
 *
 *   - a BullMQ retry stores no row twice: jobs whose merged insert
 *     ClickHouse refused (its table not there yet, as in the window before
 *     the migrate Job creates it) all fail and store nothing, and their
 *     retries store each job's rows exactly once;
 *   - under load, merged inserts send a fraction of the statements one per
 *     job sends, and make fewer parts.
 *
 * Over a MergeTree on the server's `default` cluster - and, with
 * TEST_CLICKHOUSE_KEEPER=true on a server started as Compose runs it
 * (Clickhouse/config.d/cluster.xml), a ReplicatedMergeTree on the
 * `oneuptime` cluster as well. Opt in locally:
 *
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18581 \
 *   TEST_CLICKHOUSE_KEEPER=true \
 *     npx jest Tests/Telemetry/LowVolumeInsertMergingClickhouse.test.ts
 *
 * The App Test workflow provides the server (without a Keeper); the guard
 * at the bottom fails the run there if it ever goes missing.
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
const hasKeeper: boolean = process.env["TEST_CLICKHOUSE_KEEPER"] === "true";

jest.setTimeout(600000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const RUN: string = `${process.pid}_${Date.now()}`;

// A syslog job's worth of rows: a device's batch of lines.
const ROWS_PER_JOB: number = 5;
// The worker's TELEMETRY_CONCURRENCY: jobs at once.
const CONCURRENT_JOBS: number = 100;
const JOBS_UNDER_LOAD: number = 3000;

const TEMPLATE: JSONObject = ((): JSONObject => {
  const lines: Array<string> = fs
    .readFileSync(
      path.join(__dirname, "Fixtures", "IngestRowsByteForByte", "logs.jsonl"),
      "utf-8",
    )
    .split("\n");
  const header: number = lines.findIndex((line: string): boolean => {
    return line.startsWith("# LogItemV3 (");
  });

  return JSON.parse(lines[header + 1]!) as JSONObject;
})();

// A job's rows as syslog ingest writes them; the same _ids on each attempt.
function jobRows(job: number): Array<JSONObject> {
  const stamp: string = new Date()
    .toISOString()
    .replace("T", " ")
    .substring(0, 19);
  const rows: Array<JSONObject> = [];

  for (let index: number = 0; index < ROWS_PER_JOB; index++) {
    rows.push({
      ...TEMPLATE,
      _id: `019a1f2e-1b40-7000-8000-${String(job * 100 + index).padStart(12, "0")}`,
      createdAt: stamp,
      time: `${stamp}.000000000`,
      body: `<34>1 ${stamp} host-${job % 50} sshd ${job} - - Failed password for invalid user admin port 22 ssh2 (${index})`,
    });
  }

  return rows;
}

interface Layout {
  label: string;
  cluster: string;
  replicated: boolean;
}

const LAYOUTS: Array<Layout> = [
  {
    label: "a Distributed table over a MergeTree",
    cluster: "default",
    replicated: false,
  },
  ...(hasKeeper
    ? [
        {
          label:
            "a Distributed table over a ReplicatedMergeTree, as a OneUptime cluster stores it",
          cluster: "oneuptime",
          replicated: true,
        },
      ]
    : []),
];

integration("the low-volume telemetry types' inserts merge across jobs", () => {
  describe.each(LAYOUTS)("into $label", (layout: Layout) => {
    const database: string = `low_volume_merge_${layout.cluster}_${RUN}`;
    const model: Log = new Log();

    let clickhouse: ClickhouseDatabase;
    let client: ClickhouseClient;

    /*
     * The log service syslog and fluent logs insert through, writing one of
     * the suite's tables: insertJsonRows writes `INSERT INTO <its table>`.
     */
    function targetFor(table: string): FanInInsertTarget {
      const service: LogService = new LogService(clickhouse);

      service.ingestDatabase = clickhouse;
      service.ingestDatabaseClient = client;
      service.model.tableName = table;

      return service as unknown as FanInInsertTarget;
    }

    async function scalar(
      query: string,
      params: Record<string, unknown> = {},
    ): Promise<number> {
      const result: { json: () => Promise<unknown> } = await client.query({
        query: query,
        query_params: params,
        format: "JSONEachRow",
      });

      return Number(((await result.json()) as Array<{ n: string }>)[0]!.n);
    }

    // A local table from the Log model, and the Distributed table in front of it.
    async function createTables(table: string): Promise<void> {
      const columns: Statement = new StatementGenerator<Log>({
        modelType: Log,
        database: clickhouse,
      }).toColumnsCreateStatement(model.tableColumns);
      const engine: string = layout.replicated
        ? `ReplicatedMergeTree('/clickhouse/tables/${database}/${table}Local', 'r1')`
        : "MergeTree";

      await client.command({
        query: `CREATE TABLE ${database}.${table}Local (${columns.query}) ENGINE = ${engine} PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")})`,
        query_params: columns.query_params,
      });
      await client.command({
        query: `CREATE TABLE ${database}.${table} AS ${database}.${table}Local ENGINE = Distributed('${layout.cluster}', '${database}', '${table}Local', ${model.shardingKey || "rand()"})`,
      });
    }

    async function storedRowsOfJob(
      table: string,
      job: number,
    ): Promise<number> {
      return scalar(
        `SELECT count() AS n FROM ${database}.${table}Local WHERE _id IN {ids:Array(String)}`,
        {
          ids: jobRows(job).map((row: JSONObject): string => {
            return String(row["_id"]);
          }),
        },
      );
    }

    /*
     * Runs `jobs` jobs as the telemetry worker does - CONCURRENT_JOBS at a
     * time, each handing the writer its rows and waiting for their ack -
     * and says how each ended.
     */
    async function runJobs(data: {
      writer: TelemetryFanInWriter;
      target: FanInInsertTarget;
      jobs: Array<number>;
      // A token of each job's own, as main gave the low-volume types.
      tokenOf?: ((job: number) => string) | undefined;
    }): Promise<Map<number, "stored" | "failed">> {
      const outcomes: Map<number, "stored" | "failed"> = new Map();
      const queue: Array<number> = [...data.jobs];

      const worker: () => Promise<void> = async (): Promise<void> => {
        for (;;) {
          const job: number | undefined = queue.shift();

          if (job === undefined) {
            return;
          }

          try {
            const submitted: FanInSubmitResult = await data.writer.submit(
              data.target,
              jobRows(job),
              data.tokenOf ? { dedupToken: data.tokenOf(job) } : undefined,
            );
            await submitted.flushed;
            outcomes.set(job, "stored");
          } catch {
            outcomes.set(job, "failed");
          }
        }
      };

      await Promise.all(
        Array.from({ length: CONCURRENT_JOBS }, (): Promise<void> => {
          return worker();
        }),
      );
      await data.writer.flushAll();

      return outcomes;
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
        database: "default",
        request_timeout: 240000,
        compression: { request: true, response: true },
      };

      const setup: ClickhouseDatabase = new ClickhouseDatabase(options);
      const setupClient: ClickhouseClient = await setup.connect(options);

      await setupClient.command({
        query: `CREATE DATABASE IF NOT EXISTS ${database}`,
      });
      await setup.disconnect();

      clickhouse = new ClickhouseDatabase({ ...options, database: database });
      client = await clickhouse.connect({ ...options, database: database });

      await createTables("RetriedLogs");
      await createTables("PerJobLogs");
      await createTables("MergedLogs");
    });

    beforeEach(async (): Promise<void> => {
      await client.command({ query: "SYSTEM FLUSH LOGS" });
    });

    afterAll(async (): Promise<void> => {
      if (client) {
        await client.command({
          query: `DROP DATABASE IF EXISTS ${database} SYNC`,
        });
      }

      if (clickhouse) {
        await clickhouse.disconnect();
      }
    });

    test("a BullMQ retry of jobs whose merged insert ClickHouse refused stores each job's rows exactly once", async () => {
      const table: string = "RetriedLogs";
      const target: FanInInsertTarget = targetFor(table);
      const jobs: Array<number> = Array.from(
        { length: 20 },
        (_: unknown, job: number): number => {
          return job + 1;
        },
      );
      const writerOptions: FanInWriterOptions = {
        ...readFanInWriterOptionsFromEnv(),
        // The twenty jobs in one batch, inserted as soon as they wait.
        flushAtSubmissions: jobs.length,
        maxWaitMs: 60_000,
        retryMaxAttempts: 1,
        // Acked once stored, so what a retry finds is what ClickHouse has.
        insertClickhouseSettings: {
          ...readFanInWriterOptionsFromEnv().insertClickhouseSettings,
          wait_for_async_insert: 1,
        },
      };

      // The table not there yet, as before the migrate Job creates it.
      await client.command({
        query: `RENAME TABLE ${database}.${table} TO ${database}.${table}NotYet`,
      });

      const first: Map<number, "stored" | "failed"> = await runJobs({
        writer: new TelemetryFanInWriter(writerOptions),
        target: target,
        jobs: jobs,
      });

      // Refused whole: every job in the batch failed, and nothing is stored.
      expect(Array.from(new Set(first.values()))).toEqual(["failed"]);
      expect(first.size).toBe(jobs.length);
      expect(
        await scalar(`SELECT count() AS n FROM ${database}.${table}Local`),
      ).toBe(0);

      await client.command({
        query: `RENAME TABLE ${database}.${table}NotYet TO ${database}.${table}`,
      });

      // BullMQ runs each failed job again, with the same rows.
      const retried: Map<number, "stored" | "failed"> = await runJobs({
        writer: new TelemetryFanInWriter(writerOptions),
        target: target,
        jobs: Array.from(first.keys()),
      });

      expect(Array.from(new Set(retried.values()))).toEqual(["stored"]);
      await client.command({
        query: `SYSTEM FLUSH DISTRIBUTED ${database}.${table}`,
      });

      // Every job's rows, once: none lost, none twice.
      for (const job of jobs) {
        expect(await storedRowsOfJob(table, job)).toBe(ROWS_PER_JOB);
      }
      expect(
        await scalar(`SELECT count() AS n FROM ${database}.${table}Local`),
      ).toBe(jobs.length * ROWS_PER_JOB);
    });

    test("under load, merged inserts send a fraction of the statements one per job sends, and make fewer parts", async () => {
      const jobs: Array<number> = Array.from(
        { length: JOBS_UNDER_LOAD },
        (_: unknown, job: number): number => {
          return 10000 + job;
        },
      );

      interface Load {
        statements: number;
        parts: number;
        stored: number;
      }

      const measure: (
        table: string,
        tokenOf?: (job: number) => string,
      ) => Promise<Load> = async (
        table: string,
        tokenOf?: (job: number) => string,
      ): Promise<Load> => {
        const since: string = String(
          (
            (await (
              await client.query({
                query: "SELECT toString(now64(6)) AS t",
                format: "JSONEachRow",
              })
            ).json()) as Array<{ t: string }>
          )[0]!.t,
        );

        // The worker's own writer, with production's options.
        const outcomes: Map<number, "stored" | "failed"> = await runJobs({
          writer: new TelemetryFanInWriter(readFanInWriterOptionsFromEnv()),
          target: targetFor(table),
          jobs: jobs,
          tokenOf: tokenOf,
        });

        expect(Array.from(new Set(outcomes.values()))).toEqual(["stored"]);

        // The last flush stored, then ClickHouse's own logs read.
        await client.command({ query: "SYSTEM FLUSH ASYNC INSERT QUEUE" });
        await client.command({
          query: `SYSTEM FLUSH DISTRIBUTED ${database}.${table}`,
        });
        await client.command({ query: "SYSTEM FLUSH LOGS" });

        return {
          statements: await scalar(
            "SELECT count() AS n FROM system.query_log WHERE type = 'QueryFinish' AND query_kind = 'Insert' AND event_time_microseconds >= toDateTime64({since:String}, 6) AND has(tables, {table:String})",
            { since: since, table: `${database}.${table}` },
          ),
          parts: await scalar(
            "SELECT count() AS n FROM system.part_log WHERE event_type = 'NewPart' AND database = {db:String} AND table = {table:String} AND event_time_microseconds >= toDateTime64({since:String}, 6)",
            { since: since, db: database, table: `${table}Local` },
          ),
          stored: await scalar(
            `SELECT count() AS n FROM ${database}.${table}Local`,
          ),
        };
      };

      // As main inserted the low-volume types: a statement a job, under its token.
      const perJob: Load = await measure(
        "PerJobLogs",
        (job: number): string => {
          return `${job}:PerJobLogs:0`;
        },
      );
      // As they insert now: merged across jobs.
      const merged: Load = await measure("MergedLogs");

      // Every row stored, either way.
      expect(perJob.stored).toBe(JOBS_UNDER_LOAD * ROWS_PER_JOB);
      expect(merged.stored).toBe(JOBS_UNDER_LOAD * ROWS_PER_JOB);

      expect(perJob.statements).toBe(JOBS_UNDER_LOAD);
      expect(merged.statements * 20).toBeLessThanOrEqual(perJob.statements);

      expect(merged.parts).toBeGreaterThan(0);
      expect(merged.parts * 2).toBeLessThanOrEqual(perJob.parts);
    });
  });
});

describe("LowVolumeInsertMergingClickhouse needs its server in CI", () => {
  test("TEST_CLICKHOUSE_URL is set wherever CI runs this suite", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
