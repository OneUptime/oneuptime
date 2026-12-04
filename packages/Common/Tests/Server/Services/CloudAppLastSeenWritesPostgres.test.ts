import Entities from "../../../Models/DatabaseModels/Index";
import CloudApp from "../../../Models/DatabaseModels/CloudApp";
import GlobalCache from "../../../Server/Infrastructure/GlobalCache";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import CloudAppService from "../../../Server/Services/CloudAppService";
import Query from "../../../Server/Types/Database/Query";
import AppPlatformsSummaryReader from "../../../Server/Utils/AppPlatforms/AppPlatformsSummary";
import logger from "../../../Server/Utils/Logger";
import { CloudAppIdentity } from "../../../Server/Utils/Telemetry/CloudAppIdentity";
import GreaterThan from "../../../Types/BaseDatabase/GreaterThan";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { CloudAppTelemetrySignal } from "../../../Types/Cloud/CloudAppTelemetrySignal";
import { CloudResourceKind } from "../../../Types/Cloud/CloudResourceKind";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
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
import { DataSource, Logger as TypeOrmLogger } from "typeorm";

/*
 * WHAT AN APP'S "STILL SENDING" WRITES TO POSTGRES, AND WHAT READS ITS LAST
 * SEEN (#12720).
 *
 * The ingest marks an App Platforms app as sending once per kind of
 * telemetry in each five-minute fence window (CloudAppService.recordApp,
 * from OtelIngestBaseService): up to three writes of its row a window, each
 * moving lastSeenAt and the kind's <signal>LastReceivedAt. lastSeenAt had an
 * index of its own, so none of those writes could be HOT: each wrote an
 * entry into every index of the table and left a dead one in each for
 * vacuum. Now no index names it. Only a database answers whether that is
 * HOT, so this runs the service's own code on clones of the migrated
 * CloudApp and CloudResource tables and reads the table's counts:
 *
 *   - the migrated table: no index names lastSeenAt;
 *   - an hour of telemetry, three kinds an app every five minutes: nearly
 *     every write HOT, where with lastSeenAt indexed none was;
 *   - every read of lastSeenAt keeps an index and its answer: the age-out of
 *     an environment's apps that stopped sending (deleteUnseenForResource),
 *     the App Platforms summary's count of the apps heard from in its live
 *     window, and the apps table's Last Seen filter - each reads the
 *     project's or the environment's apps by an index of theirs, past
 *     20,000 apps of other projects, and checks lastSeenAt on the row.
 *
 * Opt in with RUN_POSTGRES_CLOUD_APP_LAST_SEEN_WRITES_TESTS=true against a
 * Postgres migrated to the current head - the Postgres Schema Drift
 * workflow's database right after its drift check (CI runs it in
 * .github/workflows/postgres-schema-drift.yaml). The tables' structure is
 * cloned into a unique schema that is dropped afterwards, and public's
 * indexes of each are built on the clone under their own names. One
 * connection, so each statement's counts are flushed before they are read
 * (pg_stat_force_next_flush). Credentials from DATABASE_USERNAME /
 * DATABASE_PASSWORD, database from CLOUD_APP_LAST_SEEN_WRITES_TEST_DATABASE_NAME
 * or DATABASE_NAME, endpoint from CLOUD_APP_LAST_SEEN_WRITES_TEST_DATABASE_HOST
 * / _PORT (default localhost:5400).
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_CLOUD_APP_LAST_SEEN_WRITES_TESTS"] === "true"
    ? describe
    : describe.skip;

// An hour of telemetry is some 4,000 writes through the service, on one connection.
jest.setTimeout(10 * 60 * 1000);

const APPS_TABLE: string = "CloudApp";
const ENVIRONMENTS_TABLE: string = "CloudResource";
const TABLES: Array<string> = [ENVIRONMENTS_TABLE, APPS_TABLE];

// The index the migration drops, as TypeORM named it.
const LAST_SEEN_INDEX: string = "IDX_3559fd131c468d3c10e62f6c30";

// Columns every row written here fills; every other NOT NULL is relaxed.
const KEPT_NOT_NULL: Array<string> = [
  "_id",
  "createdAt",
  "updatedAt",
  "version",
  "projectId",
];

// pg_get_indexdef's " ON <table> USING ", to build an index on the clone.
const ON_TABLE: RegExp = / ON (?:public\.)?"?\w+"? USING /;
// A plan node that reads something: "Seq Scan", "Index Scan", ...
const A_SCAN: RegExp = / Scan$/;
// The statements that read or write the apps.
const ON_THE_APPS: RegExp = /"CloudApp"/;
const A_WRITE_OR_READ: RegExp = /^(SELECT|UPDATE|DELETE|WITH)\b/i;

const PROJECT_ID: ObjectID = ObjectID.generate();
const MINUTE: number = 60 * 1000;
const T0: Date = new Date("2026-12-04T10:00:30.000Z");

// This project's environments, each with its apps; and one archived.
const ENVIRONMENTS: number = 4;
const APPS_PER_ENVIRONMENT: number = 30;
const APPS: number = ENVIRONMENTS * APPS_PER_ENVIRONMENT;
const ENVIRONMENT_IDS: Array<ObjectID> = Array.from(
  { length: ENVIRONMENTS },
  (): ObjectID => {
    return ObjectID.generate();
  },
);
const ARCHIVED_ENVIRONMENT_ID: ObjectID = ObjectID.generate();
const ARCHIVED_APPS: number = 5;

// Every other project's apps the reads go past.
const OTHER_PROJECTS: number = 400;
const OTHER_ENVIRONMENTS: number = 800;
const OTHER_APPS: number = 20000;

const SIGNALS: Array<CloudAppTelemetrySignal> = [
  CloudAppTelemetrySignal.Traces,
  CloudAppTelemetrySignal.Logs,
  CloudAppTelemetrySignal.Metrics,
];

function at(minutes: number): Date {
  return new Date(T0.getTime() + minutes * MINUTE);
}

// An ECS service of an environment, as the ingest reads it off a resource.
function identity(environment: number, index: number): CloudAppIdentity {
  const name: string = `checkout-${environment}-${index.toString().padStart(3, "0")}`;
  return {
    name,
    nameAttribute: "aws.ecs.task.family",
    groupName: "production",
    groupAttribute: "aws.ecs.cluster.arn",
    telemetryAttributes: {
      "aws.ecs.task.family": name,
      "aws.ecs.cluster.arn":
        "arn:aws:ecs:eu-west-1:123456789012:cluster/production",
    },
    appKey: `${environment.toString(16)}${index.toString(16).padStart(31, "0")}`,
    serviceName: name,
    revision: "42",
    revisionAttribute: "aws.ecs.task.revision",
    serviceVersion: "1.42.7",
    image: `123456789012.dkr.ecr.eu-west-1.amazonaws.com/shop/${name}:1.42.7`,
    providerResourceId: null,
  };
}

interface TableCounts {
  updates: number;
  hot: number;
}

interface Statement {
  sql: string;
  params: Array<unknown>;
}

// Every statement TypeORM sends, as it sends it: what the reads ask, to EXPLAIN.
class StatementRecorder implements TypeOrmLogger {
  public statements: Array<Statement> = [];

  public logQuery(query: string, parameters?: Array<unknown>): void {
    this.statements.push({ sql: query, params: parameters || [] });
  }

  public logQueryError(): void {
    return;
  }

  public logQuerySlow(): void {
    return;
  }

  public logSchemaBuild(): void {
    return;
  }

  public logMigration(): void {
    return;
  }

  public log(): void {
    return;
  }
}

interface PlanNode {
  "Node Type": string;
  "Index Name"?: string;
  "Relation Name"?: string;
  Plans?: Array<PlanNode>;
}

function nodesOf(plan: PlanNode): Array<PlanNode> {
  return [
    plan,
    ...(plan.Plans || []).flatMap((child: PlanNode): Array<PlanNode> => {
      return nodesOf(child);
    }),
  ];
}

describePostgres(
  "what an app's last seen writes, and what reads it, on Postgres (#12720)",
  () => {
    const schema: string = `cloud_app_last_seen_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")
      .substring(0, 12)}`;
    const recorder: StatementRecorder = new StatementRecorder();
    let database: DataSource;

    async function countsOf(): Promise<TableCounts> {
      await database.query("SELECT pg_stat_force_next_flush()");
      await database.query("SELECT pg_stat_clear_snapshot()");
      const stored: Array<TableCounts> = await database.query(
        `SELECT pg_stat_get_tuples_updated(c."oid")::int AS "updates",
                pg_stat_get_tuples_hot_updated(c."oid")::int AS "hot"
           FROM pg_class c
          WHERE c."oid" = $1::regclass`,
        [`"${schema}"."${APPS_TABLE}"`],
      );
      return stored[0]!;
    }

    // What a round of writes cost the apps' table.
    async function writesOf(write: () => Promise<void>): Promise<TableCounts> {
      const before: TableCounts = await countsOf();
      await write();
      const after: TableCounts = await countsOf();
      return {
        updates: after.updates - before.updates,
        hot: after.hot - before.hot,
      };
    }

    function sum(rounds: Array<TableCounts>): TableCounts {
      return rounds.reduce(
        (total: TableCounts, round: TableCounts): TableCounts => {
          return {
            updates: total.updates + round.updates,
            hot: total.hot + round.hot,
          };
        },
        { updates: 0, hot: 0 },
      );
    }

    async function indexesOf(
      table: string,
      tableSchema: string = schema,
    ): Promise<Map<string, string>> {
      const stored: Array<{ name: string; definition: string }> =
        await database.query(
          `SELECT indexname AS "name", indexdef AS "definition"
             FROM pg_indexes WHERE schemaname = $1 AND tablename = $2`,
          [tableSchema, table],
        );
      return new Map<string, string>(
        stored.map((index: { name: string; definition: string }) => {
          return [index.name, index.definition];
        }),
      );
    }

    // Public's indexes of a table, built on the clone under their own names.
    async function copyIndexes(table: string): Promise<void> {
      const indexes: Array<{ name: string; definition: string }> =
        await database.query(
          `SELECT ic.relname AS "name", pg_get_indexdef(i.indexrelid) AS "definition"
             FROM pg_index i
             JOIN pg_class ic ON ic.oid = i.indexrelid
            WHERE i.indrelid = $1::regclass AND i.indisvalid`,
          [`public."${table}"`],
        );
      expect(indexes.length).toBeGreaterThan(1);
      for (const index of indexes) {
        if (!ON_TABLE.test(index.definition)) {
          throw new Error(
            `Cannot copy an index of ${table}: ${index.definition}`,
          );
        }
        await database.query(
          index.definition.replace(
            ON_TABLE,
            ` ON "${schema}"."${table}" USING `,
          ),
        );
      }
    }

    // As the table was before: lastSeenAt indexed, as the generator wrote it.
    async function asBefore(): Promise<void> {
      await database.query(
        `CREATE INDEX "${LAST_SEEN_INDEX}" ON "${schema}"."${APPS_TABLE}" ("lastSeenAt")`,
      );
    }

    // The environments of this project, an archived one, and other projects'.
    async function seedEnvironments(): Promise<void> {
      for (const [id, isArchived] of [
        ...ENVIRONMENT_IDS.map(
          (environmentId: ObjectID): [ObjectID, boolean] => {
            return [environmentId, false];
          },
        ),
        [ARCHIVED_ENVIRONMENT_ID, true] as [ObjectID, boolean],
      ]) {
        await database.query(
          `INSERT INTO "${schema}"."${ENVIRONMENTS_TABLE}"
             ("_id", "version", "projectId", "name", "cloudResourceKind", "isArchived")
           VALUES ($1, 1, $2, $3, $4, $5)`,
          [
            id.toString(),
            PROJECT_ID.toString(),
            `environment-${id.toString().substring(0, 8)}`,
            CloudResourceKind.Environment,
            isArchived,
          ],
        );
      }
      await database.query(
        `INSERT INTO "${schema}"."${ENVIRONMENTS_TABLE}"
           ("_id", "version", "projectId", "name", "cloudResourceKind", "isArchived")
         SELECT ('40000000-0000-4000-8000-' || lpad(g::text, 12, '0'))::uuid, 1,
                ('30000000-0000-4000-8000-' || lpad((g % ${OTHER_PROJECTS})::text, 12, '0'))::uuid,
                'environment-' || g, $1, false
           FROM generate_series(0, ${OTHER_ENVIRONMENTS - 1}) g`,
        [CloudResourceKind.Environment],
      );
    }

    // Other projects' apps, every one seen within the last minutes.
    async function seedOtherApps(seenAt: Date): Promise<void> {
      await database.query(
        `INSERT INTO "${schema}"."${APPS_TABLE}"
           ("version", "projectId", "cloudResourceId", "name", "appKey",
            "cloudPlatform", "telemetryAttributes", "lastSeenAt")
         SELECT 1,
                ('30000000-0000-4000-8000-' || lpad(((g % ${OTHER_ENVIRONMENTS}) % ${OTHER_PROJECTS})::text, 12, '0'))::uuid,
                ('40000000-0000-4000-8000-' || lpad((g % ${OTHER_ENVIRONMENTS})::text, 12, '0'))::uuid,
                'app-' || g, md5(g::text), 'aws-ecs',
                jsonb_build_object('aws.ecs.task.family', 'app-' || g),
                $1::timestamptz - make_interval(secs => g % 240)
           FROM generate_series(1, ${OTHER_APPS}) g`,
        [seenAt],
      );
    }

    // One kind of telemetry from an app at `when`, as the ingest marks it.
    async function send(data: {
      environment: number;
      index: number;
      signal: CloudAppTelemetrySignal;
      when: Date;
    }): Promise<void> {
      await CloudAppService.recordApp({
        projectId: PROJECT_ID,
        cloudResourceId: ENVIRONMENT_IDS[data.environment]!,
        cloudPlatform: "aws-ecs",
        identity: identity(data.environment, data.index),
        signal: data.signal,
        now: data.when,
      });
    }

    /*
     * A fence window of telemetry starting at `start`: each app's traces,
     * logs and metrics, a minute and a half apart, as their batches come.
     * `sending` says which apps still send.
     */
    async function aWindow(
      start: Date,
      sending: (
        environment: number,
        index: number,
      ) => boolean = (): boolean => {
        return true;
      },
    ): Promise<void> {
      for (let signal: number = 0; signal < SIGNALS.length; signal++) {
        const when: Date = new Date(start.getTime() + signal * 90 * 1000);
        for (
          let environment: number = 0;
          environment < ENVIRONMENTS;
          environment++
        ) {
          for (let index: number = 0; index < APPS_PER_ENVIRONMENT; index++) {
            if (sending(environment, index)) {
              await send({
                environment,
                index,
                signal: SIGNALS[signal]!,
                when,
              });
            }
          }
        }
      }
    }

    // The first window, which makes the apps, then an hour of windows.
    async function anHourOfTelemetry(): Promise<Array<TableCounts>> {
      await aWindow(T0);
      const rounds: Array<TableCounts> = [];
      for (let round: number = 1; round <= 12; round++) {
        rounds.push(
          await writesOf(async () => {
            await aWindow(at(5 * round));
          }),
        );
      }
      return rounds;
    }

    // The plan Postgres makes for a statement, as the driver sent it.
    async function planOf(statement: Statement): Promise<Array<PlanNode>> {
      const stored: Array<{ "QUERY PLAN": Array<{ Plan: PlanNode }> }> =
        await database.query(
          `EXPLAIN (FORMAT JSON) ${statement.sql}`,
          statement.params,
        );
      return nodesOf(stored[0]!["QUERY PLAN"][0]!.Plan);
    }

    /*
     * What each read of the apps in a plan reads: "<node type> on <index>"
     * or "<node type> of CloudApp". A bitmap heap scan reads the pages its
     * bitmap index scan found, so the index scan names the read.
     */
    function appScansOf(plan: Array<PlanNode>): Array<string> {
      return plan
        .filter((node: PlanNode): boolean => {
          return (
            A_SCAN.test(node["Node Type"]) &&
            node["Node Type"] !== "Bitmap Heap Scan" &&
            (node["Relation Name"] === APPS_TABLE ||
              (Boolean(node["Index Name"]) && !node["Relation Name"]))
          );
        })
        .map((node: PlanNode): string => {
          return node["Index Name"]
            ? `${node["Node Type"]} on ${node["Index Name"]}`
            : `${node["Node Type"]} of ${node["Relation Name"] || ""}`;
        });
    }

    // The indexes of the apps' table each scan of `scans` reads.
    async function indexesRead(scans: Array<string>): Promise<Array<string>> {
      const indexes: Map<string, string> = await indexesOf(APPS_TABLE);
      return scans
        .map((scan: string): string => {
          const name: string = scan.split(" on ")[1] || "";
          return indexes.get(name) || scan;
        })
        .filter((definition: string): boolean => {
          // A bitmap index scan of another table's index (the environments').
          return !definition.startsWith("Bitmap Index Scan on");
        });
    }

    // The statements that read or write the apps, of those sent since `from`.
    function appStatementsSince(from: number): Array<Statement> {
      return recorder.statements
        .slice(from)
        .filter((statement: Statement): boolean => {
          return (
            A_WRITE_OR_READ.test(statement.sql.trim()) &&
            ON_THE_APPS.test(statement.sql)
          );
        });
    }

    async function liveApps(): Promise<Array<{ appKey: string }>> {
      return await database.query(
        `SELECT "appKey" FROM "${schema}"."${APPS_TABLE}"
          WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "appKey"`,
        [PROJECT_ID.toString()],
      );
    }

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["CLOUD_APP_LAST_SEEN_WRITES_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["CLOUD_APP_LAST_SEEN_WRITES_TEST_DATABASE_PORT"] ||
            "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["CLOUD_APP_LAST_SEEN_WRITES_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema,
        synchronize: false,
        logging: ["query"],
        logger: recorder,
        // One connection: a statement's counts are flushed before it answers.
        extra: { options: `-c search_path=${schema}`, max: 1 },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);
    });

    beforeEach(async () => {
      for (const level of ["debug", "info", "warn", "error"] as const) {
        jest.spyOn(logger, level).mockImplementation((() => {
          return undefined;
        }) as never);
      }
      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database);
      jest.spyOn(GlobalCache, "getString").mockResolvedValue(null);
      jest.spyOn(GlobalCache, "setString").mockResolvedValue(undefined);
      jest.spyOn(GlobalCache, "deleteKey").mockResolvedValue(undefined);
      jest.spyOn(CloudAppService, "onTriggerRealtime").mockResolvedValue();
      jest.spyOn(CloudAppService, "onTriggerWorkflow").mockResolvedValue();

      // Fresh tables for every test: a HOT update needs room on its page.
      for (const table of [...TABLES].reverse()) {
        await database.query(`DROP TABLE IF EXISTS "${schema}"."${table}"`);
      }
      for (const table of TABLES) {
        await database.query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL EXCLUDING INDEXES)`,
        );
        await copyIndexes(table);
        // Vacuum, when it comes, is the test's to say.
        await database.query(
          `ALTER TABLE "${schema}"."${table}" SET (autovacuum_enabled = false)`,
        );
        const columns: Array<{ column_name: string }> = await database.query(
          `SELECT column_name FROM information_schema.columns
            WHERE table_schema = $1 AND table_name = $2 AND is_nullable = 'NO'`,
          [schema, table],
        );
        for (const column of columns) {
          if (!KEPT_NOT_NULL.includes(column.column_name)) {
            await database.query(
              `ALTER TABLE "${schema}"."${table}" ALTER COLUMN "${column.column_name}" DROP NOT NULL`,
            );
          }
        }
      }
      await seedEnvironments();
      recorder.statements = [];
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    afterAll(async () => {
      if (database?.isInitialized) {
        try {
          await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        } finally {
          await database.destroy();
        }
      }
    });

    test("the migrated table: no index names lastSeenAt, and the clone the tests write to has the migrated indexes", async () => {
      const indexes: Map<string, string> = await indexesOf(
        APPS_TABLE,
        "public",
      );
      expect(indexes.size).toBeGreaterThan(1);
      for (const [name, definition] of indexes) {
        expect({ name, definition }).toEqual({
          name,
          definition: expect.not.stringContaining('"lastSeenAt"'),
        });
      }
      expect(indexes.has(LAST_SEEN_INDEX)).toBe(false);
      expect([...(await indexesOf(APPS_TABLE)).keys()].sort()).toEqual(
        [...indexes.keys()].sort(),
      );
    });

    test("nearly every write of an hour of telemetry is HOT; with lastSeenAt indexed, none was", async () => {
      const migrated: Array<TableCounts> = await anHourOfTelemetry();

      // Each app's row says when each kind last came, and when any did.
      const kept: Array<{
        lastSeenAt: Date;
        tracesLastReceivedAt: Date;
        logsLastReceivedAt: Date;
        metricsLastReceivedAt: Date;
      }> = await database.query(
        `SELECT "lastSeenAt", "tracesLastReceivedAt", "logsLastReceivedAt",
                "metricsLastReceivedAt"
           FROM "${schema}"."${APPS_TABLE}" WHERE "projectId" = $1`,
        [PROJECT_ID.toString()],
      );
      expect(kept).toHaveLength(APPS);
      for (const row of kept) {
        expect({
          lastSeenAt: new Date(row.lastSeenAt),
          tracesLastReceivedAt: new Date(row.tracesLastReceivedAt),
          logsLastReceivedAt: new Date(row.logsLastReceivedAt),
          metricsLastReceivedAt: new Date(row.metricsLastReceivedAt),
        }).toEqual({
          lastSeenAt: new Date(at(60).getTime() + 180 * 1000),
          tracesLastReceivedAt: at(60),
          logsLastReceivedAt: new Date(at(60).getTime() + 90 * 1000),
          metricsLastReceivedAt: new Date(at(60).getTime() + 180 * 1000),
        });
      }

      // The same hour on the table as it was.
      await database.query(`TRUNCATE "${schema}"."${APPS_TABLE}"`);
      await asBefore();
      const before: Array<TableCounts> = await anHourOfTelemetry();

      // eslint-disable-next-line no-console
      console.info(
        `An hour of telemetry from ${APPS} apps, three kinds each every five minutes, no vacuum; HOT a window. Migrated: ${migrated
          .map((round: TableCounts): string => {
            return `${round.hot}/${round.updates}`;
          })
          .join(" ")}. lastSeenAt indexed: ${before
          .map((round: TableCounts): string => {
            return `${round.hot}/${round.updates}`;
          })
          .join(" ")}.`,
      );

      // Every app, once a kind a window.
      for (const round of [...migrated, ...before]) {
        expect(round.updates).toBe(SIGNALS.length * APPS);
      }

      /*
       * One row a statement, so a page is pruned between writes: a write
       * finds room on its own page, as long as no snapshot older than the
       * last write's old version keeps the page from being pruned. A round
       * that meets autovacuum's analyze of a table of the database, which
       * takes one, moves some rows.
       */
      expect(sum(migrated).hot / sum(migrated).updates).toBeGreaterThanOrEqual(
        0.95,
      );
      // A write that moves an indexed column writes every index.
      expect(sum(before)).toEqual({
        updates: 12 * SIGNALS.length * APPS,
        hot: 0,
      });
    });

    describe("every read of lastSeenAt keeps an index, past every other project's apps", () => {
      // The apps of the first environment that stopped sending after T0.
      const GONE: number = 8;

      function stillSending(environment: number, index: number): boolean {
        return environment !== 0 || index >= GONE;
      }

      /*
       * Other projects' apps; then this project's, all of them at T0, and all
       * but the first environment's GONE in each window of the hour after;
       * and the archived environment's apps, through the table, as a sweep
       * left them.
       */
      async function seed(): Promise<void> {
        await seedOtherApps(at(60));
        await aWindow(T0);
        for (let round: number = 1; round <= 12; round++) {
          await aWindow(at(5 * round), stillSending);
        }
        await database.query(
          `INSERT INTO "${schema}"."${APPS_TABLE}"
             ("version", "projectId", "cloudResourceId", "name", "appKey", "lastSeenAt")
           SELECT 1, $1, $2, 'archived-' || g, md5('archived-' || g), $3
             FROM generate_series(1, ${ARCHIVED_APPS}) g`,
          [PROJECT_ID.toString(), ARCHIVED_ENVIRONMENT_ID.toString(), at(60)],
        );
        for (const table of TABLES) {
          await database.query(`ANALYZE "${schema}"."${table}"`);
        }
      }

      test("the age-out of an environment's apps reads that environment's apps by its index, and deletes exactly the ones that stopped sending", async () => {
        await seed();

        const from: number = recorder.statements.length;
        const deleted: number = await CloudAppService.deleteUnseenForResource({
          cloudResourceId: ENVIRONMENT_IDS[0]!,
          olderThan: at(30),
        });
        const sent: Array<Statement> = appStatementsSince(from);

        expect(deleted).toBe(GONE);
        const left: Array<{ appKey: string }> = await liveApps();
        expect(left).toHaveLength(APPS - GONE + ARCHIVED_APPS);
        for (let index: number = 0; index < APPS_PER_ENVIRONMENT; index++) {
          expect({
            index,
            left: left.some((row: { appKey: string }): boolean => {
              return row.appKey === identity(0, index).appKey;
            }),
          }).toEqual({ index, left: index >= GONE });
        }

        expect(sent.length).toBeGreaterThan(0);
        for (const statement of sent) {
          const read: Array<string> = await indexesRead(
            appScansOf(await planOf(statement)),
          );
          expect(read.length).toBeGreaterThan(0);
          for (const definition of read) {
            // The environment's index, or the primary key a write finds its rows by.
            expect(definition).toMatch(
              /USING btree \("cloudResourceId"\)|USING btree \(_id\)/,
            );
          }
        }
      });

      test("the App Platforms summary's count of the apps heard from in its live window reads the project's apps by an index of theirs, and counts them right", async () => {
        await seed();

        const from: number = recorder.statements.length;
        const running: PositiveNumber = await CloudAppService.countBy({
          query: {
            projectId: PROJECT_ID,
            cloudResource: AppPlatformsSummaryReader.getEnvironmentsQuery(),
            lastSeenAt: new GreaterThan<Date>(at(45)),
          } as Query<CloudApp>,
          props: { isRoot: true },
        });
        const sent: Array<Statement> = appStatementsSince(from);

        // Every app still sending; none of the archived environment's.
        expect(running.toNumber()).toBe(APPS - GONE);

        expect(sent.length).toBeGreaterThan(0);
        for (const statement of sent) {
          const read: Array<string> = await indexesRead(
            appScansOf(await planOf(statement)),
          );
          expect(read.length).toBeGreaterThan(0);
          for (const definition of read) {
            expect(definition).toMatch(
              /USING btree \("projectId", "cloudResourceId", "appKey"\)|USING btree \("cloudResourceId"\)/,
            );
          }
        }
      });

      test("the apps table's Last Seen filter reads the project's apps by an index of theirs, and finds the ones seen in the range", async () => {
        await seed();

        const from: number = recorder.statements.length;
        // The first window: its last kind came three minutes into it.
        const found: Array<CloudApp> = await CloudAppService.findBy({
          query: {
            projectId: PROJECT_ID,
            lastSeenAt: new InBetween<Date>(at(-1), at(5)),
          } as Query<CloudApp>,
          select: { name: true, appKey: true, lastSeenAt: true },
          sort: { name: SortOrder.Ascending },
          skip: 0,
          limit: 10,
          props: { isRoot: true },
        });
        const sent: Array<Statement> = appStatementsSince(from);

        // The first environment's apps that stopped sending: last seen at T0.
        expect(
          found.map((app: CloudApp): string => {
            return app.appKey || "";
          }),
        ).toEqual(
          Array.from({ length: GONE }, (_: unknown, index: number): string => {
            return identity(0, index).appKey;
          }),
        );

        expect(sent.length).toBeGreaterThan(0);
        for (const statement of sent) {
          const read: Array<string> = await indexesRead(
            appScansOf(await planOf(statement)),
          );
          expect(read.length).toBeGreaterThan(0);
          for (const definition of read) {
            expect(definition).toMatch(
              /USING btree \("projectId", "cloudResourceId", "appKey"\)/,
            );
          }
        }
      });
    });
  },
);
