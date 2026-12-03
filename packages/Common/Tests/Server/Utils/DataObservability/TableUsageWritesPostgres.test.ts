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
import Entities from "../../../../Models/DatabaseModels/Index";
import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import SpanService from "../../../../Server/Services/SpanService";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import TableUsageDiscovery, {
  getTableUsageWindow,
  isEndpointsRun,
  NOTE_READS_PAGE_SIZE,
  USAGE_RETENTION_IN_DAYS,
  USAGE_WRITE_BATCH_SIZE,
} from "../../../../Server/Utils/DataObservability/TableUsageDiscovery";
import logger from "../../../../Server/Utils/Logger";
import { DataAssetAccessKind } from "../../../../Types/DataObservability/DataAssetUsage";
import { DataStoreKind } from "../../../../Types/DataSecurity/DataStoreKind";
import OneUptimeDate from "../../../../Types/Date";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import { DataSource, Logger } from "typeorm";

/*
 * What a run of table usage discovery writes, against a real Postgres
 * (#12364). The unit suite (TableUsageDiscovery.test.ts) holds what a run
 * reads and which rows it sends; this runs the statement that writes them,
 * a batch at a time: the rows it inserts and updates, the statements
 * TypeORM hands Postgres, and the row versions (xmin) they leave. A usage
 * found again as it was gets no new version. The tables the run saw read
 * are noted a page a statement (#12578).
 *
 * Opt in with RUN_POSTGRES_TABLE_USAGE_WRITES_TESTS=true against a
 * Postgres migrated to the current head: the Postgres Schema Drift
 * workflow's database right after its drift check (CI runs it in
 * .github/workflows/postgres-schema-drift.yaml). The tables' STRUCTURE is
 * cloned into a unique schema (search_path holds only that schema), and
 * dropped afterwards. Credentials come from DATABASE_USERNAME /
 * DATABASE_PASSWORD, the database from TABLE_USAGE_WRITES_TEST_DATABASE_NAME
 * or DATABASE_NAME, the endpoint from TABLE_USAGE_WRITES_TEST_DATABASE_HOST
 * / _PORT (default localhost:5400, Scripts/Dev/docker-compose.dev.yml).
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_TABLE_USAGE_WRITES_TESTS"] === "true"
    ? describe
    : describe.skip;

// What a run reads, and the table it writes.
const FIXTURE_TABLES: Array<string> = ["DataStore", "DataAsset", "Service"];
const USAGE_TABLE: string = "DataAssetUsage";

const DASHES: RegExp = /-/g;
const ROW_STATEMENT: RegExp = /^\s*(SELECT|INSERT|UPDATE|DELETE|WITH)\b/i;
const USAGE_STATEMENT: RegExp = /"DataAssetUsage"/;
const INSERT_STATEMENT: RegExp = /^\s*INSERT INTO "DataAssetUsage"/;
const READ_NOTE_STATEMENT: RegExp = /^\s*UPDATE "DataAsset"/;
// A run whose hour ends on the hour reads the endpoints; one a quarter later does not.
const ENDPOINTS_RUN: Date = new Date("2026-11-03T12:08:54.000Z");
const QUARTER_RUN: Date = new Date("2026-11-03T12:23:54.000Z");
const LAST_CALL: string = "2026-11-03 11:40:00";

// Every statement the suite's connection runs, as TypeORM hands it over.
class StatementLog implements Logger {
  public statements: Array<string> = [];

  public logQuery(query: string): void {
    this.statements.push(query);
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

  // The statements that read or write usage rows.
  public usageStatements(): Array<string> {
    return this.statements.filter((statement: string): boolean => {
      return ROW_STATEMENT.test(statement) && USAGE_STATEMENT.test(statement);
    });
  }

  public usageInserts(): Array<string> {
    return this.statements.filter((statement: string): boolean => {
      return INSERT_STATEMENT.test(statement);
    });
  }

  // The statements that note the tables' last reads.
  public readNotes(): Array<string> {
    return this.statements.filter((statement: string): boolean => {
      return READ_NOTE_STATEMENT.test(statement);
    });
  }
}

// A table's last read as kept, and its row version.
interface ReadRow {
  lastReadAt: string | null;
  unreadSince: string | null;
  xmin: string;
}

// One span group, as ClickHouse hands it back: a service calling a table.
interface Call {
  table: number;
  service: number;
  calls: number;
  errors?: number | undefined;
  operation?: string | undefined;
  route?: string | undefined;
  // As ClickHouse writes a time; LAST_CALL when not given.
  lastCall?: string | undefined;
}

interface UsageRow {
  _id: string;
  dataAssetId: string;
  serviceId: string;
  serviceName: string;
  accessKind: string;
  usageKey: string;
  operations: Array<string>;
  callCount: number;
  errorCount: number;
  firstSeenAt: Date;
  lastSeenAt: Date;
  isAiApp: boolean;
  endpoints: Array<string> | null;
  updatedAt: Date;
  version: number;
  xmin: string;
}

describePostgres(
  "the usage rows a table usage discovery run writes, against Postgres (#12364)",
  () => {
    const schema: string = `table_usage_writes_${ObjectID.generate()
      .toString()
      .replace(DASHES, "")}`;
    const statementLog: StatementLog = new StatementLog();
    const projectId: ObjectID = ObjectID.generate();
    const storeId: ObjectID = ObjectID.generate();
    let database: DataSource;
    let tableIds: Array<string>;
    let serviceIds: Array<string>;
    // What the run's ClickHouse reads hand back.
    let calls: Array<Call>;
    let modelCallers: Array<number>;
    // A run's usage reads: the hour's first quarter has the calls.
    let quartersRead: number = 0;

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["TABLE_USAGE_WRITES_TEST_DATABASE_HOST"] || "localhost",
        port: Number(
          process.env["TABLE_USAGE_WRITES_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["TABLE_USAGE_WRITES_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema,
        synchronize: false,
        logger: statementLog,
        extra: {
          options: `-c search_path=${schema}`,
        },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);

      for (const table of [...FIXTURE_TABLES, USAGE_TABLE]) {
        await database.query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );
      }

      /*
       * A fixture names only what a run reads; ids stay NOT NULL. The usage
       * table keeps every constraint it has: the write fills it alone.
       */
      const columns: Array<{ table_name: string; column_name: string }> =
        await database.query(
          `SELECT table_name, column_name FROM information_schema.columns
           WHERE table_schema = $1 AND is_nullable = 'NO' AND column_name <> '_id'
             AND table_name = ANY($2::text[])`,
          [schema, FIXTURE_TABLES],
        );

      for (const column of columns) {
        await database.query(
          `ALTER TABLE "${schema}"."${column.table_name}" ALTER COLUMN "${column.column_name}" DROP NOT NULL`,
        );
      }

      expect(
        (await database.query("SELECT current_schema()"))[0].current_schema,
      ).toBe(schema);
    });

    afterAll(async () => {
      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    beforeEach(async () => {
      for (const level of ["debug", "info", "warn", "error"] as const) {
        jest.spyOn(logger, level).mockImplementation(() => {
          return undefined as never;
        });
      }

      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database as never);

      // Nothing kept between runs: each run reads its hour.
      jest
        .spyOn(GlobalCache, "getStrings")
        .mockImplementation(async (_namespace: string, keys: Array<string>) => {
          return keys.map((): null => {
            return null;
          });
        });
      jest.spyOn(GlobalCache, "setString").mockResolvedValue(undefined);

      jest.spyOn(SpanService, "executeQuery").mockImplementation((async (
        statement: Statement,
      ) => {
        return {
          json: async () => {
            return { data: answer(statement) };
          },
        };
      }) as never);

      for (const table of [USAGE_TABLE, ...FIXTURE_TABLES]) {
        await database.query(`DELETE FROM "${schema}"."${table}"`);
      }

      calls = [];
      modelCallers = [];
      statementLog.statements = [];
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    function group(call: Call): JSONObject {
      return {
        serviceId: serviceIds[call.service]!,
        dbSystem: "postgresql",
        dbNamespace: "shop",
        serverAddress: "db",
        collection: `table_${call.table}`,
        operation: call.operation || "SELECT",
        callCount: String(call.calls),
        errorCount: String(call.errors || 0),
        lastSeenAt: call.lastCall || LAST_CALL,
      };
    }

    function answer(statement: Statement): Array<JSONObject> {
      if (statement.query.includes("isLlmSpan")) {
        return modelCallers.map((service: number): JSONObject => {
          return { serviceId: serviceIds[service]! };
        });
      }

      if (statement.query.includes("ANY INNER JOIN")) {
        return calls
          .filter((call: Call): boolean => {
            return Boolean(call.route);
          })
          .map((call: Call): JSONObject => {
            return { ...group(call), route: call.route! };
          });
      }

      quartersRead++;

      return quartersRead === 1 ? calls.map(group) : [];
    }

    async function seed(tables: number, services: number): Promise<void> {
      await database.query(
        `INSERT INTO "DataStore" ("_id", "projectId", "name", "kind", "isArchived", "isTableHealthEnabled", "tableHealthTarget")
         VALUES ($1, $2, 'shop', $3, false, true, $4)`,
        [
          storeId.toString(),
          projectId.toString(),
          DataStoreKind.PostgreSql,
          JSON.stringify({ databaseName: "shop", host: "db" }),
        ],
      );

      tableIds = Array.from({ length: tables }, (): string => {
        return ObjectID.generate().toString();
      });
      serviceIds = Array.from({ length: services }, (): string => {
        return ObjectID.generate().toString();
      });

      await database.query(
        `INSERT INTO "DataAsset" ("_id", "projectId", "dataStoreId", "schemaName", "name", "isDropped")
         SELECT "id", $1, $2, 'public', 'table_' || ("n" - 1), false
         FROM unnest($3::uuid[]) WITH ORDINALITY AS "asset"("id", "n")`,
        [projectId.toString(), storeId.toString(), tableIds],
      );
      await database.query(
        `INSERT INTO "Service" ("_id", "projectId", "name")
         SELECT "id", $1, 'service-' || ("n" - 1)
         FROM unnest($2::uuid[]) WITH ORDINALITY AS "service"("id", "n")`,
        [projectId.toString(), serviceIds],
      );
    }

    // Every service calling every table, each with its own count.
    function everyCall(tables: number, services: number): Array<Call> {
      const all: Array<Call> = [];

      for (let table: number = 0; table < tables; table++) {
        for (let service: number = 0; service < services; service++) {
          all.push({ table, service, calls: 1 + table + service });
        }
      }

      return all;
    }

    async function run(now: Date): Promise<number> {
      quartersRead = 0;
      statementLog.statements = [];

      return await TableUsageDiscovery.discoverProject({ projectId, now });
    }

    async function usages(): Promise<Map<string, UsageRow>> {
      const rows: Array<UsageRow> = await database.query(
        `SELECT "_id"::text AS "_id", "dataAssetId"::text AS "dataAssetId",
           "serviceId"::text AS "serviceId", "serviceName", "accessKind",
           "usageKey", "operations", "callCount", "errorCount", "firstSeenAt",
           "lastSeenAt", "isAiApp", "endpoints", "updatedAt", "version",
           xmin::text AS xmin
         FROM "DataAssetUsage"`,
      );

      return new Map(
        rows.map((row: UsageRow): [string, UsageRow] => {
          return [`${row.dataAssetId}:${row.usageKey}`, row];
        }),
      );
    }

    function keyOf(
      table: number,
      service: number,
      kind: DataAssetAccessKind = DataAssetAccessKind.Read,
    ): string {
      return `${tableIds[table]}:${serviceIds[service]}:${kind}`;
    }

    function usageOf(
      rows: Map<string, UsageRow>,
      table: number,
      service: number,
      kind: DataAssetAccessKind = DataAssetAccessKind.Read,
    ): UsageRow {
      return rows.get(keyOf(table, service, kind))!;
    }

    // The usages kept before that have a new row version: written again.
    function rewritten(
      before: Map<string, UsageRow>,
      after: Map<string, UsageRow>,
    ): Array<string> {
      return [...before.keys()]
        .filter((key: string): boolean => {
          return (
            after.has(key) && before.get(key)!.xmin !== after.get(key)!.xmin
          );
        })
        .sort();
    }

    function added(
      before: Map<string, UsageRow>,
      after: Map<string, UsageRow>,
    ): Array<string> {
      return [...after.keys()]
        .filter((key: string): boolean => {
          return !before.has(key);
        })
        .sort();
    }

    test("the runs pick their hours as these tests need", () => {
      expect(isEndpointsRun(getTableUsageWindow(ENDPOINTS_RUN))).toBe(true);
      expect(isEndpointsRun(getTableUsageWindow(QUARTER_RUN))).toBe(false);
    });

    test("20,000 usages are written a batch a statement: the run's usage statements stay within 25", async () => {
      await seed(2_000, 10);
      calls = everyCall(2_000, 10);

      expect(await run(QUARTER_RUN)).toBe(20_000);

      const rows: Map<string, UsageRow> = await usages();

      expect(rows.size).toBe(20_000);
      expect(statementLog.usageInserts()).toHaveLength(
        Math.ceil(20_000 / USAGE_WRITE_BATCH_SIZE),
      );
      expect(statementLog.usageStatements().length).toBeLessThanOrEqual(25);

      const usage: UsageRow = usageOf(rows, 1_234, 7);

      expect({
        serviceName: usage.serviceName,
        accessKind: usage.accessKind,
        usageKey: usage.usageKey,
        operations: usage.operations,
        callCount: usage.callCount,
        errorCount: usage.errorCount,
        firstSeenAt: usage.firstSeenAt.toISOString(),
        lastSeenAt: usage.lastSeenAt.toISOString(),
        isAiApp: usage.isAiApp,
        endpoints: usage.endpoints,
        version: usage.version,
      }).toEqual({
        serviceName: "service-7",
        accessKind: DataAssetAccessKind.Read,
        usageKey: `${serviceIds[7]}:${DataAssetAccessKind.Read}`,
        operations: ["SELECT"],
        callCount: 1 + 1_234 + 7,
        errorCount: 0,
        firstSeenAt: "2026-11-03T11:40:00.000Z",
        lastSeenAt: "2026-11-03T11:40:00.000Z",
        isAiApp: false,
        endpoints: null,
        version: 1,
      });

      // Run again, finding every usage as it was: no row is written again.
      await run(QUARTER_RUN);

      const again: Map<string, UsageRow> = await usages();

      expect(rewritten(rows, again)).toEqual([]);
      expect(statementLog.usageInserts()).toHaveLength(
        Math.ceil(20_000 / USAGE_WRITE_BATCH_SIZE),
      );
      expect(statementLog.usageStatements().length).toBeLessThanOrEqual(25);
    });

    test("the tables a run saw read are noted a page a statement, each as a write of its own noted it (#12578)", async () => {
      await seed(2_000, 10);
      calls = everyCall(2_000, 10);

      // Read within the hour of the run's reads (11:40): kept as they are.
      const keptAsTheyAre: Array<string> = tableIds.slice(1_000, 1_500);
      await database.query(
        `UPDATE "DataAsset" SET "lastReadAt" = $2, "unreadSince" = $2 WHERE "_id" = ANY($1::uuid[])`,
        [keptAsTheyAre, "2026-11-03T11:10:00.000Z"],
      );
      // Read the day before, and unread since a month before that: moved up.
      await database.query(
        `UPDATE "DataAsset" SET "lastReadAt" = $2, "unreadSince" = $3 WHERE "_id" = ANY($1::uuid[])`,
        [
          tableIds.slice(1_500),
          "2026-11-02T09:00:00.000Z",
          "2026-10-01T00:00:00.000Z",
        ],
      );

      const reads: () => Promise<Map<string, ReadRow>> = async (): Promise<
        Map<string, ReadRow>
      > => {
        const rows: Array<{
          _id: string;
          lastReadAt: Date | null;
          unreadSince: Date | null;
          xmin: string;
        }> = await database.query(
          `SELECT "_id"::text AS "_id", "lastReadAt", "unreadSince", xmin::text AS xmin FROM "DataAsset"`,
        );

        return new Map(
          rows.map(
            (row: {
              _id: string;
              lastReadAt: Date | null;
              unreadSince: Date | null;
              xmin: string;
            }): [string, ReadRow] => {
              return [
                row._id,
                {
                  lastReadAt: row.lastReadAt?.toISOString() || null,
                  unreadSince: row.unreadSince?.toISOString() || null,
                  xmin: row.xmin,
                },
              ];
            },
          ),
        );
      };

      const before: Map<string, ReadRow> = await reads();

      expect(await run(QUARTER_RUN)).toBe(20_000);

      // 2,000 tables read 500 a page, each page's moved ones in one statement.
      expect(statementLog.readNotes().length).toBeGreaterThan(0);
      expect(statementLog.readNotes().length).toBeLessThanOrEqual(
        Math.ceil(2_000 / NOTE_READS_PAGE_SIZE),
      );

      const after: Map<string, ReadRow> = await reads();

      for (const id of tableIds) {
        if (keptAsTheyAre.includes(id)) {
          // Not written at all: the same row version.
          expect(after.get(id)).toEqual(before.get(id));
          continue;
        }

        expect({
          lastReadAt: after.get(id)!.lastReadAt,
          unreadSince: after.get(id)!.unreadSince,
        }).toEqual({
          lastReadAt: "2026-11-03T11:40:00.000Z",
          unreadSince: "2026-11-03T11:40:00.000Z",
        });
      }

      // Run again within the hour: no table's last read moves, and no statement notes one.
      await run(QUARTER_RUN);

      expect(statementLog.readNotes()).toEqual([]);
      expect(await reads()).toEqual(after);
    });

    test("a run rewrites only the usages that changed, and keeps when each was first seen", async () => {
      await seed(3, 2);
      calls = everyCall(3, 2);
      await run(QUARTER_RUN);

      const before: Map<string, UsageRow> = await usages();

      // Two usages called more, one with an operation it had not run.
      calls[1] = { ...calls[1]!, calls: 500, errors: 3 };
      calls.push({ table: 2, service: 1, calls: 1, operation: "SELECT" });
      calls.push({
        table: 0,
        service: 0,
        calls: 4,
        operation: "INSERT",
      });

      await run(new Date(QUARTER_RUN.getTime() + 60_000));

      const after: Map<string, UsageRow> = await usages();

      expect(rewritten(before, after)).toEqual(
        [keyOf(0, 1), keyOf(2, 1)].sort(),
      );
      expect(added(before, after)).toEqual([
        keyOf(0, 0, DataAssetAccessKind.Write),
      ]);
      expect(after.size).toBe(7);
      expect(
        usageOf(after, 0, 0, DataAssetAccessKind.Write).operations,
      ).toEqual(["INSERT"]);

      expect(usageOf(after, 0, 1).callCount).toBe(500);
      expect(usageOf(after, 0, 1).errorCount).toBe(3);
      expect(usageOf(after, 0, 1).version).toBe(1);
      expect(usageOf(after, 0, 1).updatedAt.getTime()).toBeGreaterThan(
        usageOf(before, 0, 1).updatedAt.getTime(),
      );
      expect(usageOf(after, 0, 1).firstSeenAt).toEqual(
        usageOf(before, 0, 1).firstSeenAt,
      );
      expect(usageOf(after, 2, 1).callCount).toBe(
        usageOf(before, 2, 1).callCount + 1,
      );
      expect(usageOf(after, 0, 0).updatedAt).toEqual(
        usageOf(before, 0, 0).updatedAt,
      );
    });

    test("a run that read no endpoints keeps a usage's own, and a service seen calling a model stays one", async () => {
      await seed(2, 2);
      calls = [
        { table: 0, service: 0, calls: 10, route: "/orders" },
        { table: 0, service: 1, calls: 20 },
        { table: 1, service: 1, calls: 30, route: "/reports" },
      ];
      modelCallers = [1];

      await run(ENDPOINTS_RUN);

      const read: Map<string, UsageRow> = await usages();

      expect(usageOf(read, 0, 0).endpoints).toEqual(["/orders"]);
      expect(usageOf(read, 0, 1).endpoints).toBeNull();
      expect(usageOf(read, 1, 1).endpoints).toEqual(["/reports"]);
      expect(
        [...read.values()]
          .filter((usage: UsageRow): boolean => {
            return usage.isAiApp;
          })
          .map((usage: UsageRow): string => {
            return usage.serviceId;
          }),
      ).toEqual([serviceIds[1], serviceIds[1]]);

      // A quarter later: the calls moved on, no endpoints or model calls read.
      calls = calls.map((call: Call): Call => {
        return { ...call, calls: call.calls + 1 };
      });
      modelCallers = [];

      await run(QUARTER_RUN);

      const after: Map<string, UsageRow> = await usages();

      expect(rewritten(read, after)).toEqual(
        [keyOf(0, 0), keyOf(0, 1), keyOf(1, 1)].sort(),
      );
      expect(usageOf(after, 0, 0).endpoints).toEqual(["/orders"]);
      expect(usageOf(after, 0, 1).endpoints).toBeNull();
      expect(usageOf(after, 1, 1).endpoints).toEqual(["/reports"]);
      expect(usageOf(after, 0, 1).isAiApp).toBe(true);
      expect(usageOf(after, 1, 1).isAiApp).toBe(true);
      expect(usageOf(after, 0, 0).isAiApp).toBe(false);
    });

    test("a usage not seen for the retention is deleted after the run's write, and the rest are kept", async () => {
      await seed(3, 1);
      calls = [
        { table: 0, service: 0, calls: 1 },
        { table: 1, service: 0, calls: 1 },
      ];
      await run(QUARTER_RUN);

      // Just past the retention since the first two were last seen.
      const later: Date = new Date(
        OneUptimeDate.addRemoveDurationInDays(
          new Date("2026-11-03T11:40:00.000Z"),
          USAGE_RETENTION_IN_DAYS,
        ).getTime() +
          60 * 60 * 1000,
      );

      // The first is still called; the second is not; a third starts.
      calls = [
        { table: 0, service: 0, calls: 2, lastCall: "2026-12-03 12:00:00" },
        { table: 2, service: 0, calls: 1, lastCall: "2026-12-03 12:00:00" },
      ];
      await run(later);

      expect([...(await usages()).keys()].sort()).toEqual(
        [keyOf(0, 0), keyOf(2, 0)].sort(),
      );
    });
  },
);
