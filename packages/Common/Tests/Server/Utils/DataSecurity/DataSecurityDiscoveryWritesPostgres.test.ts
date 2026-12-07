import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";
import Entities from "../../../../Models/DatabaseModels/Index";
import CloudConnection from "../../../../Models/DatabaseModels/CloudConnection";
import DataStore from "../../../../Models/DatabaseModels/DataStore";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import Queue from "../../../../Server/Infrastructure/Queue";
import ChangeEventService from "../../../../Server/Services/ChangeEventService";
import DataStoreAccessService, {
  ACCESS_BULK_WRITE_BATCH_SIZE,
} from "../../../../Server/Services/DataStoreAccessService";
import DataStoreService from "../../../../Server/Services/DataStoreService";
import CreateBy from "../../../../Server/Types/Database/CreateBy";
import {
  CloudDataSecurityReadResult,
  CloudDataStoreRead,
} from "../../../../Server/Utils/DataSecurity/Cloud/DataSecurityCloudTypes";
import DataSecurityDiscovery, {
  ACCESS_SEEN_REFRESH_IN_MS,
  STORE_SEEN_REFRESH_IN_MS,
} from "../../../../Server/Utils/DataSecurity/DataSecurityDiscovery";
import DataSecurityIssueAlerts from "../../../../Server/Utils/DataSecurity/DataSecurityIssueAlerts";
import DataSecurityIssueReconciler from "../../../../Server/Utils/DataSecurity/DataSecurityIssueReconciler";
import DataSecurityRunner, {
  DATA_SECURITY_CONNECTIONS_PAGE_SIZE,
  DISCOVERY_PROJECTS_PAGE_SIZE,
  LAST_CONFIGURATION_READS_STATEMENT,
} from "../../../../Server/Utils/DataSecurity/DataSecurityRunner";
import { DataSecurityConnectionRead } from "../../../../Server/Utils/DataSecurity/DataSecurityJobs";
import DataSecurityScan from "../../../../Models/DatabaseModels/DataSecurityScan";
import DataSecurityTracedAccess, {
  TRACED_ACCESS_CREATE_BATCH_SIZE,
  TRACED_USE_REFRESH_IN_MS,
  TracedUse,
} from "../../../../Server/Utils/DataSecurity/DataSecurityTracedAccess";
import {
  DataSecurityScanKind,
  DataSecurityScanStatus,
} from "../../../../Server/Utils/DataSecurity/DataSecurityFindingWriter";
import { DECLARED_STORE_DISCOVERED_FROM } from "../../../../Server/Utils/DataSecurity/DataStoreSources";
import DeclaredDataStores from "../../../../Server/Utils/DataSecurity/DeclaredDataStores";
import logger from "../../../../Server/Utils/Logger";
import { CloudProvider } from "../../../../Types/Cloud/CloudPlatform";
import {
  DataStoreAccessEntry,
  DataStoreAccessLevel,
  DataStorePrincipalType,
} from "../../../../Types/DataSecurity/DataStoreAccess";
import {
  DataStoreKind,
  DataStoreProvider,
} from "../../../../Types/DataSecurity/DataStoreKind";
import OneUptimeDate from "../../../../Types/Date";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import EntityType from "../../../../Types/Telemetry/EntityType";
import { DataSource, Logger } from "typeorm";

/*
 * What Data Security's discovery and its cloud reads write, against a real
 * Postgres (#12346, #12363). The unit suite (DataSecurityDiscovery.test.ts)
 * holds which columns each write carries; this runs the statements: the
 * bulk ones in DataStoreService and DataStoreAccessService, the reads a
 * page at a time, and the writes a whole sweep and a whole read make, by
 * the statements TypeORM hands Postgres and the row versions (xmin) they
 * leave. A row found again as it is gets no new version. It also runs the
 * lists of projects each schedule is queued for (#12346, #12149), the
 * cloud connections Data Security judges due (#12626) and the reads of
 * only some of their accounts (#12625), and the access entries of the
 * services traces show using the stores (#12492).
 *
 * Opt in with RUN_POSTGRES_DATA_SECURITY_DISCOVERY_WRITES_TESTS=true
 * against a Postgres migrated to the current head: the Postgres Schema
 * Drift workflow's database right after its drift check (CI runs it in
 * .github/workflows/postgres-schema-drift.yaml). The tables' STRUCTURE is
 * cloned into a unique schema (search_path holds only that schema), and
 * dropped afterwards. Credentials come from DATABASE_USERNAME /
 * DATABASE_PASSWORD, the database from
 * DATA_SECURITY_DISCOVERY_WRITES_TEST_DATABASE_NAME or DATABASE_NAME, the
 * endpoint from DATA_SECURITY_DISCOVERY_WRITES_TEST_DATABASE_HOST / _PORT
 * (default localhost:5400, Scripts/Dev/docker-compose.dev.yml).
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_DATA_SECURITY_DISCOVERY_WRITES_TESTS"] === "true"
    ? describe
    : describe.skip;

const TABLES: Array<string> = [
  "Project",
  "CloudConnection",
  "CloudAccount",
  "CloudResource",
  "DatabaseServer",
  "InventoryItem",
  "SecurityEventConnection",
  "SecurityLogSource",
  "SecurityTelemetrySource",
  "DetectionRule",
  "NetworkDevice",
  "DataStore",
  "DataStoreAccess",
  "Service",
  "RumApplication",
  "DataSecuritySetting",
  "DataSecurityScan",
];

const DASHES: RegExp = /-/g;
const ROW_STATEMENT: RegExp = /^\s*(SELECT|INSERT|UPDATE|DELETE|WITH)\b/i;
const T0: Date = new Date("2026-10-27T12:00:00.000Z");
const MINUTE_IN_MS: number = 60 * 1000;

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

  // The statements that read or write rows: never a transaction's own.
  public rowStatements(): Array<string> {
    return this.statements.filter((statement: string): boolean => {
      return ROW_STATEMENT.test(statement);
    });
  }

  // The statements that write `table`, however TypeORM names it.
  public writesTo(table: string): Array<string> {
    const writes: RegExp = new RegExp(
      `^\\s*(INSERT INTO|UPDATE|DELETE FROM)\\s+("[^"]+"\\.)?"${table}"`,
      "i",
    );

    return this.statements.filter((statement: string): boolean => {
      return writes.test(statement);
    });
  }
}

describePostgres(
  "Data Security discovery's and cloud reads' writes against Postgres (#12346, #12363)",
  () => {
    const schema: string = `data_security_writes_${ObjectID.generate()
      .toString()
      .replace(DASHES, "")}`;
    const statementLog: StatementLog = new StatementLog();
    const projectId: ObjectID = ObjectID.generate();
    const otherProjectId: ObjectID = ObjectID.generate();
    const connectionId: ObjectID = ObjectID.generate();
    let database: DataSource;
    let clock: Date;
    let createSpy: jest.SpyInstance;
    let errorSpy: jest.SpyInstance;

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["DATA_SECURITY_DISCOVERY_WRITES_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["DATA_SECURITY_DISCOVERY_WRITES_TEST_DATABASE_PORT"] ||
            "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["DATA_SECURITY_DISCOVERY_WRITES_TEST_DATABASE_NAME"] ||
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

      for (const table of TABLES) {
        await database.query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );
      }

      // A fixture names only what a statement reads; ids stay NOT NULL.
      const columns: Array<{ table_name: string; column_name: string }> =
        await database.query(
          `SELECT table_name, column_name FROM information_schema.columns
           WHERE table_schema = $1 AND is_nullable = 'NO' AND column_name <> '_id'`,
          [schema],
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
      for (const level of ["debug", "info", "warn"] as const) {
        jest.spyOn(logger, level).mockImplementation(() => {
          return undefined as never;
        });
      }

      errorSpy = jest.spyOn(logger, "error").mockImplementation(() => {
        return undefined as never;
      });
      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database as never);

      clock = T0;
      jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
        return new Date(clock.getTime());
      });

      // What discovery hands on: the evaluation it queues, a store's Timeline and issues.
      jest.spyOn(Queue, "addJob").mockResolvedValue(undefined as never);
      jest.spyOn(DeclaredDataStores, "declareProject").mockResolvedValue({});
      jest
        .spyOn(DataStoreService, "writeArchivedFeed")
        .mockResolvedValue(undefined);
      jest
        .spyOn(DataStoreService, "writeRestoredFeed")
        .mockResolvedValue(undefined);
      jest
        .spyOn(DataSecurityIssueReconciler, "resolveIssuesOfArchivedStore")
        .mockResolvedValue([]);
      jest
        .spyOn(DataSecurityIssueAlerts, "resolveForClosedIssues")
        .mockResolvedValue(0);
      // A new store is the row discovery built; its hooks have suites of their own.
      createSpy = jest
        .spyOn(DataStoreService, "create")
        .mockImplementation((async (
          createBy: CreateBy<DataStore>,
        ): Promise<DataStore> => {
          return await database.getRepository(DataStore).save(createBy.data);
        }) as never);

      for (const table of [...TABLES].reverse()) {
        await database.query(`DELETE FROM "${schema}"."${table}"`);
      }

      statementLog.statements = [];
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    // Each row's version: a row written gets a new one.
    async function versionsOf(table: string): Promise<Map<string, string>> {
      const rows: Array<{ _id: string; xmin: string }> = await database.query(
        `SELECT "_id"::text AS "_id", xmin::text AS xmin FROM "${table}"`,
      );

      return new Map(
        rows.map((row: { _id: string; xmin: string }): [string, string] => {
          return [row._id, row.xmin];
        }),
      );
    }

    function changedRows(
      before: Map<string, string>,
      after: Map<string, string>,
    ): Array<string> {
      return [...after.keys()].filter((id: string): boolean => {
        return before.get(id) !== after.get(id);
      });
    }

    async function insertResource(data: {
      name: string;
      type: string;
      providerResourceId: string;
      tags?: JSONObject | undefined;
      properties?: JSONObject | undefined;
      inventoriedAt?: Date | undefined;
      isArchived?: boolean | undefined;
      project?: ObjectID | undefined;
    }): Promise<void> {
      await database.query(
        `INSERT INTO "CloudResource" ("_id", "projectId", "name", "cloudProvider",
           "cloudResourceType", "providerResourceId", "cloudAccountId",
           "cloudRegion", "cloudTags", "cloudProperties", "inventoriedAt", "isArchived")
         VALUES ($1, $2, $3, $4, $5, $6, '123456789012', 'us-east-1', $7, $8, $9, $10)`,
        [
          ObjectID.generate().toString(),
          (data.project || projectId).toString(),
          data.name,
          CloudProvider.AWS,
          data.type,
          data.providerResourceId,
          data.tags ? JSON.stringify(data.tags) : null,
          data.properties ? JSON.stringify(data.properties) : null,
          data.inventoriedAt || null,
          Boolean(data.isArchived),
        ],
      );
    }

    async function insertStore(data: {
      storeKey: string;
      kind: DataStoreKind;
      discoveredFrom: string;
      name?: string | undefined;
      isArchived?: boolean | undefined;
      lastSeenAt?: Date | null | undefined;
      posture?: unknown;
      deletedAt?: Date | undefined;
      project?: ObjectID | undefined;
    }): Promise<string> {
      const id: string = ObjectID.generate().toString();

      await database.query(
        `INSERT INTO "DataStore" ("_id", "projectId", "storeKey", "kind", "name",
           "discoveredFrom", "isArchived", "lastSeenAt", "posture", "deletedAt", "updatedAt")
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9::jsonb, $10, $11)`,
        [
          id,
          (data.project || projectId).toString(),
          data.storeKey,
          data.kind,
          data.name || data.storeKey,
          data.discoveredFrom,
          Boolean(data.isArchived),
          data.lastSeenAt === undefined ? null : data.lastSeenAt,
          data.posture === undefined ? null : JSON.stringify(data.posture),
          data.deletedAt || null,
          T0,
        ],
      );

      return id;
    }

    async function storeRow(id: string): Promise<{
      lastSeenAt: Date | null;
      configurationReadAt: Date | null;
      posture: unknown;
      updatedAt: Date;
      isArchived: boolean;
      cloudTags: unknown;
    }> {
      return (
        await database.query(
          `SELECT "lastSeenAt", "configurationReadAt", "posture", "updatedAt", "isArchived", "cloudTags"
           FROM "DataStore" WHERE "_id" = $1`,
          [id],
        )
      )[0];
    }

    describe("the bulk statements", () => {
      test("markSeen marks the named stores of the project not seen lately, never one seen since, deleted, or another project's", async () => {
        const stale: string = await insertStore({
          storeKey: "stale",
          kind: DataStoreKind.AwsS3Bucket,
          discoveredFrom: "Cloud inventory",
          lastSeenAt: new Date(T0.getTime() - 2 * 60 * MINUTE_IN_MS),
        });
        const never: string = await insertStore({
          storeKey: "never",
          kind: DataStoreKind.AwsS3Bucket,
          discoveredFrom: "Cloud inventory",
          lastSeenAt: null,
        });
        const fresh: string = await insertStore({
          storeKey: "fresh",
          kind: DataStoreKind.AwsS3Bucket,
          discoveredFrom: "Cloud inventory",
          lastSeenAt: new Date(T0.getTime() - 10 * MINUTE_IN_MS),
        });
        // Seen later than this sweep's time: never moved back.
        const later: string = await insertStore({
          storeKey: "later",
          kind: DataStoreKind.AwsS3Bucket,
          discoveredFrom: "Cloud inventory",
          lastSeenAt: new Date(T0.getTime() + 10 * MINUTE_IN_MS),
        });
        const deleted: string = await insertStore({
          storeKey: "deleted",
          kind: DataStoreKind.AwsS3Bucket,
          discoveredFrom: "Cloud inventory",
          lastSeenAt: new Date(T0.getTime() - 2 * 60 * MINUTE_IN_MS),
          deletedAt: T0,
        });
        const elsewhere: string = await insertStore({
          storeKey: "elsewhere",
          kind: DataStoreKind.AwsS3Bucket,
          discoveredFrom: "Cloud inventory",
          lastSeenAt: new Date(T0.getTime() - 2 * 60 * MINUTE_IN_MS),
          project: otherProjectId,
        });
        const before: Map<string, string> = await versionsOf("DataStore");
        const seenAt: Date = new Date(T0.getTime() + MINUTE_IN_MS);

        statementLog.statements = [];

        await DataStoreService.markSeen({
          projectId,
          dataStoreIds: [stale, never, fresh, later, deleted, elsewhere].map(
            (id: string): ObjectID => {
              return new ObjectID(id);
            },
          ),
          seenAt,
          notSeenSince: new Date(seenAt.getTime() - STORE_SEEN_REFRESH_IN_MS),
        });

        expect(
          changedRows(before, await versionsOf("DataStore")).sort(),
        ).toEqual([stale, never].sort());
        expect((await storeRow(stale)).lastSeenAt).toEqual(seenAt);
        expect((await storeRow(never)).lastSeenAt).toEqual(seenAt);
        expect((await storeRow(later)).lastSeenAt).toEqual(
          new Date(T0.getTime() + 10 * MINUTE_IN_MS),
        );
        // A sighting changes nothing anybody set: updatedAt stays.
        expect((await storeRow(stale)).updatedAt).toEqual(T0);
        expect(statementLog.writesTo("DataStore")).toHaveLength(1);
      });

      test("markSeen of more than a thousand stores marks them all, a thousand a statement", async () => {
        await database.query(
          `INSERT INTO "DataStore" ("_id", "projectId", "storeKey", "kind", "discoveredFrom", "isArchived", "lastSeenAt")
           SELECT gen_random_uuid(), $1, 'bucket-' || i, $2, 'Cloud inventory', false, $3
           FROM generate_series(1, 2500) AS i`,
          [
            projectId.toString(),
            DataStoreKind.AwsS3Bucket,
            new Date(T0.getTime() - 2 * 60 * MINUTE_IN_MS),
          ],
        );
        const ids: Array<{ _id: string }> = await database.query(
          `SELECT "_id"::text AS "_id" FROM "DataStore"`,
        );

        statementLog.statements = [];

        await DataStoreService.markSeen({
          projectId,
          dataStoreIds: ids.map((row: { _id: string }): ObjectID => {
            return new ObjectID(row._id);
          }),
          seenAt: T0,
          notSeenSince: new Date(T0.getTime() - STORE_SEEN_REFRESH_IN_MS),
        });

        expect(statementLog.writesTo("DataStore")).toHaveLength(3);
        expect(
          (
            await database.query(
              `SELECT count(*)::int AS count FROM "DataStore" WHERE "lastSeenAt" = $1`,
              [T0],
            )
          )[0].count,
        ).toBe(2500);
      });

      test("markConfigurationRead stamps the read and the posture's readAt, keeps its facts, and never moves a sighting back", async () => {
        const read: string = await insertStore({
          storeKey: "read",
          kind: DataStoreKind.AwsS3Bucket,
          discoveredFrom: "Cloud read",
          lastSeenAt: new Date(T0.getTime() - 60 * MINUTE_IN_MS),
          posture: {
            readAt: "2026-10-26T00:00:00.000Z",
            publicRead: false,
            encryptedAtRest: true,
          },
        });
        const seenLater: string = await insertStore({
          storeKey: "seen-later",
          kind: DataStoreKind.AwsS3Bucket,
          discoveredFrom: "Cloud read",
          lastSeenAt: new Date(T0.getTime() + 5 * MINUTE_IN_MS),
          posture: { readAt: "2026-10-26T00:00:00.000Z" },
        });
        const noPosture: string = await insertStore({
          storeKey: "no-posture",
          kind: DataStoreKind.AwsS3Bucket,
          discoveredFrom: "Cloud read",
        });
        // A posture that is not an object is left as it is.
        const odd: string = await insertStore({
          storeKey: "odd",
          kind: DataStoreKind.AwsS3Bucket,
          discoveredFrom: "Cloud read",
          posture: ["not", "an", "object"],
        });
        const elsewhere: string = await insertStore({
          storeKey: "elsewhere",
          kind: DataStoreKind.AwsS3Bucket,
          discoveredFrom: "Cloud read",
          posture: { readAt: "2026-10-26T00:00:00.000Z" },
          project: otherProjectId,
        });

        await DataStoreService.markConfigurationRead({
          projectId,
          dataStoreIds: [read, seenLater, noPosture, odd, elsewhere].map(
            (id: string): ObjectID => {
              return new ObjectID(id);
            },
          ),
          readAt: T0,
          postureReadAt: "2026-10-27T11:59:00.000Z",
        });

        expect(await storeRow(read)).toMatchObject({
          configurationReadAt: T0,
          lastSeenAt: T0,
          posture: {
            readAt: "2026-10-27T11:59:00.000Z",
            publicRead: false,
            encryptedAtRest: true,
          },
          updatedAt: T0,
        });
        expect((await storeRow(seenLater)).lastSeenAt).toEqual(
          new Date(T0.getTime() + 5 * MINUTE_IN_MS),
        );
        expect(await storeRow(noPosture)).toMatchObject({
          configurationReadAt: T0,
          lastSeenAt: T0,
          posture: null,
        });
        expect((await storeRow(odd)).posture).toEqual(["not", "an", "object"]);
        expect(await storeRow(elsewhere)).toMatchObject({
          configurationReadAt: null,
          posture: { readAt: "2026-10-26T00:00:00.000Z" },
        });
      });

      test("an access entry is marked seen only when not lately, and only the project's", async () => {
        const storeId: string = await insertStore({
          storeKey: "bucket",
          kind: DataStoreKind.AwsS3Bucket,
          discoveredFrom: "Cloud read",
        });
        const entries: Array<{
          id: string;
          lastSeenAt: Date;
          project: ObjectID;
        }> = [
          {
            id: ObjectID.generate().toString(),
            lastSeenAt: new Date(T0.getTime() - ACCESS_SEEN_REFRESH_IN_MS - 1),
            project: projectId,
          },
          {
            id: ObjectID.generate().toString(),
            lastSeenAt: new Date(T0.getTime() - 60 * MINUTE_IN_MS),
            project: projectId,
          },
          {
            id: ObjectID.generate().toString(),
            lastSeenAt: new Date(T0.getTime() - ACCESS_SEEN_REFRESH_IN_MS - 1),
            project: otherProjectId,
          },
        ];

        for (const [index, entry] of entries.entries()) {
          await database.query(
            `INSERT INTO "DataStoreAccess" ("_id", "projectId", "dataStoreId", "accessKey", "lastSeenAt")
             VALUES ($1, $2, $3, $4, $5)`,
            [
              entry.id,
              entry.project.toString(),
              storeId,
              `key-${index}`,
              entry.lastSeenAt,
            ],
          );
        }

        const before: Map<string, string> = await versionsOf("DataStoreAccess");

        await DataStoreAccessService.markSeen({
          projectId,
          dataStoreAccessIds: entries.map((entry: { id: string }): ObjectID => {
            return new ObjectID(entry.id);
          }),
          seenAt: T0,
          notSeenSince: new Date(T0.getTime() - ACCESS_SEEN_REFRESH_IN_MS),
        });

        expect(
          changedRows(before, await versionsOf("DataStoreAccess")),
        ).toEqual([entries[0]!.id]);
      });

      test("markUsed writes each named entry's own last use and marks it seen, in one statement; never a deleted entry or another project's (#12492)", async () => {
        const storeId: string = await insertStore({
          storeKey: "orders-db",
          kind: DataStoreKind.AwsRdsInstance,
          discoveredFrom: "Cloud read",
        });
        const before: Date = new Date(T0.getTime() - 3 * 60 * MINUTE_IN_MS);
        // The project's two, one deleted, another project's, and one not named.
        const ids: Array<string> = [];

        for (let index: number = 0; index < 5; index++) {
          const id: string = ObjectID.generate().toString();

          ids.push(id);
          await database.query(
            `INSERT INTO "DataStoreAccess" ("_id", "projectId", "dataStoreId", "accessKey",
               "lastUsedAt", "lastSeenAt", "updatedAt", "deletedAt")
             VALUES ($1, $2, $3, $4, $5, $5, $5, $6)`,
            [
              id,
              (index === 3 ? otherProjectId : projectId).toString(),
              storeId,
              `key-${index}`,
              before,
              index === 2 ? T0 : null,
            ],
          );
        }

        const versions: Map<string, string> =
          await versionsOf("DataStoreAccess");

        statementLog.statements = [];

        await DataStoreAccessService.markUsed({
          projectId,
          uses: ids
            .slice(0, 4)
            .map(
              (
                id: string,
                index: number,
              ): { dataStoreAccessId: ObjectID; lastUsedAt: Date } => {
                return {
                  dataStoreAccessId: new ObjectID(id),
                  lastUsedAt: new Date(T0.getTime() - index * MINUTE_IN_MS),
                };
              },
            ),
          seenAt: T0,
        });

        expect(statementLog.writesTo("DataStoreAccess")).toHaveLength(1);
        expect(
          changedRows(versions, await versionsOf("DataStoreAccess")).sort(),
        ).toEqual([ids[0]!, ids[1]!].sort());

        const rows: Array<{
          lastUsedAt: Date;
          lastSeenAt: Date;
          updatedAt: Date;
        }> = await database.query(
          `SELECT "lastUsedAt", "lastSeenAt", "updatedAt" FROM "DataStoreAccess" ORDER BY "accessKey"`,
        );

        expect(
          rows.map(
            (row: {
              lastUsedAt: Date;
              lastSeenAt: Date;
              updatedAt: Date;
            }): Array<unknown> => {
              return [
                row.lastUsedAt.toISOString(),
                row.lastSeenAt.toISOString(),
                row.updatedAt.getTime() > before.getTime(),
              ];
            },
          ),
        ).toEqual([
          [T0.toISOString(), T0.toISOString(), true],
          [
            new Date(T0.getTime() - MINUTE_IN_MS).toISOString(),
            T0.toISOString(),
            true,
          ],
          [before.toISOString(), before.toISOString(), false],
          [before.toISOString(), before.toISOString(), false],
          [before.toISOString(), before.toISOString(), false],
        ]);
      });

      test("markUsed of more than a thousand entries writes them all, a thousand a statement (#12492)", async () => {
        const storeId: string = await insertStore({
          storeKey: "orders-db",
          kind: DataStoreKind.AwsRdsInstance,
          discoveredFrom: "Cloud read",
        });
        const ids: Array<string> = Array.from({ length: 2_500 }, (): string => {
          return ObjectID.generate().toString();
        });

        await database.query(
          `INSERT INTO "DataStoreAccess" ("_id", "projectId", "dataStoreId", "accessKey")
           SELECT "id", $2, $3, 'key-' || "id"::text FROM unnest($1::uuid[]) AS "ids"("id")`,
          [ids, projectId.toString(), storeId],
        );
        statementLog.statements = [];

        await DataStoreAccessService.markUsed({
          projectId,
          uses: ids.map(
            (id: string): { dataStoreAccessId: ObjectID; lastUsedAt: Date } => {
              return { dataStoreAccessId: new ObjectID(id), lastUsedAt: T0 };
            },
          ),
          seenAt: T0,
        });

        expect(statementLog.writesTo("DataStoreAccess")).toHaveLength(
          Math.ceil(2_500 / ACCESS_BULK_WRITE_BATCH_SIZE),
        );
        expect(
          (
            await database.query(
              `SELECT count(*)::int AS count FROM "DataStoreAccess" WHERE "lastUsedAt" = $1 AND "lastSeenAt" = $1`,
              [T0],
            )
          )[0].count,
        ).toBe(2_500);
      });
    });

    describe("the services seen using the stores (#12492)", () => {
      const STORES: number = 2_000;
      let storeIds: Array<string>;

      beforeEach(async () => {
        storeIds = Array.from({ length: STORES }, (): string => {
          return ObjectID.generate().toString();
        });
        await database.query(
          `INSERT INTO "DataStore" ("_id", "projectId", "storeKey", "kind", "name",
             "discoveredFrom", "isArchived", "updatedAt")
           SELECT "id", $2, 'db-' || "n", $3, 'db-' || "n", 'Service map', false, $4
           FROM unnest($1::uuid[]) WITH ORDINALITY AS "stores"("id", "n")`,
          [storeIds, projectId.toString(), DataStoreKind.AwsRdsInstance, T0],
        );
        statementLog.statements = [];
      });

      function serviceIdOf(index: number): ObjectID {
        return new ObjectID(
          `66666666-6666-4666-8666-${String(index).padStart(12, "0")}`,
        );
      }

      // Service n calls store n; the map last saw each call at `seenAt`.
      function usesOf(seenAt: Date): Array<TracedUse> {
        return storeIds.map((storeId: string, index: number): TracedUse => {
          return {
            dataStoreId: new ObjectID(storeId),
            serviceId: serviceIdOf(index),
            serviceName: `service-${index}`,
            seenAt,
          };
        });
      }

      async function sync(uses: Array<TracedUse>): Promise<void> {
        await DataSecurityTracedAccess.sync({ projectId, uses, now: clock });
      }

      async function countOf(
        where: string,
        values: Array<unknown>,
      ): Promise<number> {
        return (
          await database.query(
            `SELECT count(*)::int AS count FROM "DataStoreAccess" WHERE ${where}`,
            values,
          )
        )[0].count;
      }

      test("a service map of 2,000 services each using a store is made 500 entries a statement", async () => {
        await sync(usesOf(T0));

        expect(errorSpy).not.toHaveBeenCalled();
        expect(TRACED_ACCESS_CREATE_BATCH_SIZE).toBe(500);
        expect(statementLog.writesTo("DataStoreAccess")).toHaveLength(
          STORES / TRACED_ACCESS_CREATE_BATCH_SIZE,
        );
        expect(
          await countOf(
            `"isSeenInTraces" = true AND "lastUsedAt" = $1 AND "lastSeenAt" = $1 AND "firstSeenAt" = $1
             AND "grantedVia" = 'Seen in traces' AND "principalName" LIKE 'service-%' AND "deletedAt" IS NULL`,
            [T0],
          ),
        ).toBe(STORES);
      });

      test("an evaluation that finds the service map as it was writes no entry: was an UPDATE each (#12492)", async () => {
        await sync(usesOf(T0));

        const made: Map<string, string> = await versionsOf("DataStoreAccess");

        // Ten minutes on, the map saw every call again.
        clock = new Date(T0.getTime() + 10 * MINUTE_IN_MS);
        statementLog.statements = [];

        await sync(usesOf(clock));

        expect(errorSpy).not.toHaveBeenCalled();
        expect(statementLog.writesTo("DataStoreAccess")).toEqual([]);
        // The read of the entries, a page of up to 5,000.
        expect(statementLog.rowStatements()).toHaveLength(1);
        expect(changedRows(made, await versionsOf("DataStoreAccess"))).toEqual(
          [],
        );
      });

      test("an hour on, every entry's last use is written, a thousand a statement; half a day on, the same map marks them seen, a thousand a statement", async () => {
        await sync(usesOf(T0));

        // An hour on, the map saw every call an hour after the entry's last use.
        const usedAt: Date = new Date(T0.getTime() + TRACED_USE_REFRESH_IN_MS);

        clock = new Date(usedAt.getTime() + MINUTE_IN_MS);
        statementLog.statements = [];

        await sync(usesOf(usedAt));

        expect(errorSpy).not.toHaveBeenCalled();
        expect(statementLog.writesTo("DataStoreAccess")).toHaveLength(
          STORES / ACCESS_BULK_WRITE_BATCH_SIZE,
        );
        expect(
          await countOf(`"lastUsedAt" = $1 AND "lastSeenAt" = $2`, [
            usedAt,
            clock,
          ]),
        ).toBe(STORES);

        // Half a day on, the map as it was: only marked seen.
        clock = new Date(
          clock.getTime() + ACCESS_SEEN_REFRESH_IN_MS + MINUTE_IN_MS,
        );
        statementLog.statements = [];

        await sync(usesOf(usedAt));

        expect(statementLog.writesTo("DataStoreAccess")).toHaveLength(
          STORES / ACCESS_BULK_WRITE_BATCH_SIZE,
        );
        expect(
          await countOf(`"lastUsedAt" = $1 AND "lastSeenAt" = $2`, [
            usedAt,
            clock,
          ]),
        ).toBe(STORES);
      });

      test("a service that starts using a store is added, and one that stops is removed; no other entry is written", async () => {
        await sync(usesOf(T0));

        const gone: string = (
          await database.query(
            `SELECT "_id"::text AS "_id" FROM "DataStoreAccess" WHERE "principalName" = 'service-0'`,
          )
        )[0]._id;
        const before: Map<string, string> = await versionsOf("DataStoreAccess");

        // Service 0 no longer calls store 0; a new service does.
        clock = new Date(T0.getTime() + 10 * MINUTE_IN_MS);
        statementLog.statements = [];

        await sync([
          ...usesOf(T0).slice(1),
          {
            dataStoreId: new ObjectID(storeIds[0]!),
            serviceId: serviceIdOf(STORES),
            serviceName: "billing",
            seenAt: clock,
          },
        ]);

        expect(errorSpy).not.toHaveBeenCalled();

        const added: string = (
          await database.query(
            `SELECT "_id"::text AS "_id" FROM "DataStoreAccess" WHERE "principalName" = 'billing'`,
          )
        )[0]._id;
        const live: Array<{ principalName: string }> = await database.query(
          `SELECT "principalName" FROM "DataStoreAccess" WHERE "dataStoreId" = $1 AND "deletedAt" IS NULL`,
          [storeIds[0]],
        );

        expect(live).toEqual([{ principalName: "billing" }]);
        expect(await countOf(`"deletedAt" IS NULL`, [])).toBe(STORES);
        expect(
          changedRows(before, await versionsOf("DataStoreAccess")).filter(
            (id: string): boolean => {
              return id !== added && id !== gone;
            },
          ),
        ).toEqual([]);
        // One INSERT, and the removal: never a statement an entry.
        expect(
          statementLog.writesTo("DataStoreAccess").length,
        ).toBeLessThanOrEqual(3);
      });
    });

    describe("a discovery sweep (#12346)", () => {
      async function seedSources(): Promise<void> {
        await database.query(
          `INSERT INTO "CloudAccount" ("_id", "projectId", "provider", "accountId")
           VALUES ($1, $2, $3, '123456789012')`,
          [
            ObjectID.generate().toString(),
            projectId.toString(),
            CloudProvider.AWS,
          ],
        );

        for (let index: number = 0; index < 40; index++) {
          await insertResource({
            name: `bucket-${index}`,
            type: "AWS::S3::Bucket",
            providerResourceId: `arn:aws:s3:::bucket-${index}`,
            tags: { team: "data", env: index % 2 ? "prod" : "staging" },
          });
        }

        for (let index: number = 0; index < 3; index++) {
          await insertResource({
            name: `orders-${index}`,
            type: "AWS::RDS::DBInstance",
            providerResourceId: `arn:aws:rds:us-east-1:123456789012:db:orders-${index}`,
            properties: {
              StorageEncrypted: true,
              PubliclyAccessible: false,
              BackupRetentionPeriod: 7,
            },
            inventoriedAt: new Date(T0.getTime() - 30 * MINUTE_IN_MS),
          });
        }

        // Neither archived nor a store's kind: never read as a store.
        await insertResource({
          name: "old-bucket",
          type: "AWS::S3::Bucket",
          providerResourceId: "arn:aws:s3:::old-bucket",
          isArchived: true,
        });
        await insertResource({
          name: "a-queue",
          type: "AWS::SQS::Queue",
          providerResourceId: "arn:aws:sqs:us-east-1:123456789012:a-queue",
        });

        for (let index: number = 0; index < 2; index++) {
          await database.query(
            `INSERT INTO "DatabaseServer" ("_id", "projectId", "name", "dbSystem")
             VALUES ($1, $2, $3, 'postgresql')`,
            [
              ObjectID.generate().toString(),
              projectId.toString(),
              `billing-${index}`,
            ],
          );
          await database.query(
            `INSERT INTO "InventoryItem" ("_id", "projectId", "entityType", "identifyingAttributes", "isArchived")
             VALUES ($1, $2, $3, $4, false)`,
            [
              ObjectID.generate().toString(),
              projectId.toString(),
              EntityType.Database,
              JSON.stringify({
                "db.system.name": "redis",
                "server.address": `cache-${index}.internal`,
              }),
            ],
          );
        }
      }

      test("finding every store as its row says rewrites no row; an hour on, one statement marks them seen; a change is written to its row alone", async () => {
        await seedSources();

        expect(await DataSecurityDiscovery.discoverProject(projectId)).toBe(47);
        expect(errorSpy).not.toHaveBeenCalled();

        const made: Map<string, string> = await versionsOf("DataStore");

        expect(made.size).toBe(47);

        // A quarter of an hour on, inventory read again: the same facts.
        clock = new Date(T0.getTime() + 15 * MINUTE_IN_MS);
        await database.query(
          `UPDATE "CloudResource" SET "inventoriedAt" = $1 WHERE "cloudProperties" IS NOT NULL`,
          [clock],
        );
        statementLog.statements = [];

        expect(await DataSecurityDiscovery.discoverProject(projectId)).toBe(0);

        expect(statementLog.writesTo("DataStore")).toEqual([]);
        expect(changedRows(made, await versionsOf("DataStore"))).toEqual([]);
        expect(createSpy).toHaveBeenCalledTimes(47);

        // An hour on: one statement marks every store seen.
        clock = new Date(
          T0.getTime() + STORE_SEEN_REFRESH_IN_MS + MINUTE_IN_MS,
        );
        statementLog.statements = [];

        expect(await DataSecurityDiscovery.discoverProject(projectId)).toBe(0);

        expect(statementLog.writesTo("DataStore")).toHaveLength(1);

        const seen: Map<string, string> = await versionsOf("DataStore");

        expect(changedRows(made, seen)).toHaveLength(47);
        expect(
          (
            await database.query(
              `SELECT count(*)::int AS count FROM "DataStore" WHERE "lastSeenAt" = $1`,
              [clock],
            )
          )[0].count,
        ).toBe(47);

        // A bucket's tags change: its row alone is written, with them.
        await database.query(
          `UPDATE "CloudResource" SET "cloudTags" = $1 WHERE "name" = 'bucket-0'`,
          [JSON.stringify({ team: "data", env: "staging", owner: "growth" })],
        );
        clock = new Date(clock.getTime() + 15 * MINUTE_IN_MS);
        statementLog.statements = [];

        await DataSecurityDiscovery.discoverProject(projectId);

        const changed: Array<string> = changedRows(
          seen,
          await versionsOf("DataStore"),
        );

        expect(changed).toHaveLength(1);
        expect(statementLog.writesTo("DataStore")).toHaveLength(1);
        expect((await storeRow(changed[0]!)).cloudTags).toEqual({
          team: "data",
          env: "staging",
          owner: "growth",
        });
        expect(errorSpy).not.toHaveBeenCalled();
      });

      test("more than 10,000 telemetry stores never hide a store discovery keeps: it is matched, not made twice, and one gone is archived", async () => {
        const kept: string = await insertStore({
          storeKey: "cloud:aws:AWS S3 Bucket:arn:aws:s3:::customer-exports",
          kind: DataStoreKind.AwsS3Bucket,
          discoveredFrom: "Cloud inventory",
          name: "customer-exports",
          lastSeenAt: new Date(T0.getTime() - 24 * 60 * MINUTE_IN_MS),
        });
        const gone: string = await insertStore({
          storeKey: "cloud:aws:AWS S3 Bucket:arn:aws:s3:::deleted-exports",
          kind: DataStoreKind.AwsS3Bucket,
          discoveredFrom: "Cloud inventory",
          name: "deleted-exports",
        });

        // Telemetry's stores, the newest rows: once the first 10,000 read.
        await database.query(
          `INSERT INTO "DataStore" ("_id", "projectId", "storeKey", "kind", "discoveredFrom", "isArchived", "createdAt")
           SELECT gen_random_uuid(), $1, 'telemetry:service-' || i || ':Logs', $2, 'Telemetry', false,
             now() + i * interval '1 millisecond'
           FROM generate_series(1, 10050) AS i`,
          [projectId.toString(), DataStoreKind.TelemetryLogs],
        );
        await insertResource({
          name: "customer-exports",
          type: "AWS::S3::Bucket",
          providerResourceId: "arn:aws:s3:::customer-exports",
        });

        expect(await DataSecurityDiscovery.discoverProject(projectId)).toBe(0);

        expect(createSpy).not.toHaveBeenCalled();
        expect(errorSpy).not.toHaveBeenCalled();
        expect(await storeRow(kept)).toMatchObject({
          isArchived: false,
          lastSeenAt: T0,
        });
        expect((await storeRow(gone)).isArchived).toBe(true);
        expect(
          (
            await database.query(
              `SELECT count(*)::int AS count FROM "DataStore" WHERE "kind" = $1 AND "isArchived" = false`,
              [DataStoreKind.TelemetryLogs],
            )
          )[0].count,
        ).toBe(10050);
      });
    });

    describe("a cloud read (#12363)", () => {
      const STORES: number = 1000;
      const GRANTS_PER_STORE: number = 50;

      function grantOf(
        index: number,
        overrides: Partial<DataStoreAccessEntry> = {},
      ): DataStoreAccessEntry {
        return {
          principal: `arn:aws:iam::123456789012:role/r-${index}`,
          principalType: DataStorePrincipalType.Role,
          accessLevel: DataStoreAccessLevel.Read,
          grantedVia: "Bucket policy",
          isExternal: false,
          isPublic: false,
          ...overrides,
        };
      }

      function readsOf(
        access: (store: number) => Array<DataStoreAccessEntry>,
      ): Array<CloudDataStoreRead> {
        return Array.from(
          { length: STORES },
          (_: unknown, store: number): CloudDataStoreRead => {
            return {
              identity: {
                kind: DataStoreKind.AwsS3Bucket,
                name: `bucket-${store}`,
                providerResourceId: `arn:aws:s3:::bucket-${store}`,
                accountNumber: "123456789012",
                region: "us-east-1",
              },
              posture: {
                readAt: clock.toISOString(),
                publicRead: false,
                encryptedAtRest: true,
              },
              tags: { team: "data" },
              sizeInBytes: 1048576 * (store + 1),
              objectCount: 10 * store,
              access: access(store),
            };
          },
        );
      }

      function everyGrant(): Array<DataStoreAccessEntry> {
        return Array.from(
          { length: GRANTS_PER_STORE },
          (_: unknown, index: number): DataStoreAccessEntry => {
            return grantOf(index);
          },
        );
      }

      async function record(
        stores: Array<CloudDataStoreRead>,
      ): Promise<number> {
        const result: CloudDataSecurityReadResult = {
          stores,
          warnings: [],
          complete: true,
        };

        return await DataSecurityDiscovery.recordCloudReads({
          projectId,
          cloudConnectionId: connectionId,
          provider: DataStoreProvider.Aws,
          result,
        });
      }

      test("read again unchanged, 1,000 stores and 50,000 grants take fewer than 100 statements and rewrite no grant; a grant added, changed or revoked is written", async () => {
        expect(await record(readsOf(everyGrant))).toBe(STORES);
        expect(errorSpy).not.toHaveBeenCalled();

        const grants: Map<string, string> = await versionsOf("DataStoreAccess");

        expect(grants.size).toBe(STORES * GRANTS_PER_STORE);

        // An hour on, the same read: no grant written at all.
        clock = new Date(T0.getTime() + 60 * MINUTE_IN_MS);
        statementLog.statements = [];

        expect(await record(readsOf(everyGrant))).toBe(STORES);

        // Was some 53,000: an UPDATE a store and a grant, and two SELECTs a store.
        expect(statementLog.rowStatements().length).toBeLessThan(100);
        expect(statementLog.writesTo("DataStoreAccess")).toEqual([]);
        expect(statementLog.writesTo("DataStore")).toHaveLength(1);
        expect(
          changedRows(grants, await versionsOf("DataStoreAccess")),
        ).toEqual([]);
        // When each store was read moves on, so a fix waiting on a read sees it.
        expect(
          (
            await database.query(
              `SELECT count(*)::int AS count FROM "DataStore"
               WHERE "configurationReadAt" = $1 AND "posture"->>'readAt' = $2`,
              [clock, clock.toISOString()],
            )
          )[0].count,
        ).toBe(STORES);

        // Half a day on: every grant marked seen, a thousand a statement.
        clock = new Date(
          T0.getTime() + ACCESS_SEEN_REFRESH_IN_MS + 2 * 60 * MINUTE_IN_MS,
        );
        statementLog.statements = [];

        expect(await record(readsOf(everyGrant))).toBe(STORES);

        expect(statementLog.rowStatements().length).toBeLessThan(100);
        expect(statementLog.writesTo("DataStoreAccess")).toHaveLength(
          (STORES * GRANTS_PER_STORE) / 1000,
        );
        expect(
          (
            await database.query(
              `SELECT count(*)::int AS count FROM "DataStoreAccess" WHERE "lastSeenAt" = $1`,
              [clock],
            )
          )[0].count,
        ).toBe(STORES * GRANTS_PER_STORE);

        // The first bucket's grants change in the cloud: one added, one changed, one revoked.
        const marked: Map<string, string> = await versionsOf("DataStoreAccess");

        clock = new Date(clock.getTime() + 60 * MINUTE_IN_MS);
        statementLog.statements = [];

        expect(
          await record(
            readsOf((store: number): Array<DataStoreAccessEntry> => {
              if (store !== 0) {
                return everyGrant();
              }

              return [
                ...everyGrant().slice(0, GRANTS_PER_STORE - 1),
                grantOf(0, { grantedVia: "ACL: AllUsers", isPublic: true }),
              ].map((grant: DataStoreAccessEntry, index: number) => {
                return index === 1 ? { ...grant, isExternal: true } : grant;
              });
            }),
          ),
        ).toBe(STORES);

        const changed: Array<string> = changedRows(
          marked,
          await versionsOf("DataStoreAccess"),
        );
        const firstStoreGrants: Array<{
          principal: string;
          grantedVia: string;
          isExternal: boolean;
          isPublic: boolean;
        }> = await database.query(
          `SELECT a."principal", a."grantedVia", a."isExternal", a."isPublic"
           FROM "DataStoreAccess" a JOIN "DataStore" s ON s."_id" = a."dataStoreId"
           WHERE s."name" = 'bucket-0' ORDER BY a."principal", a."grantedVia"`,
        );

        // The changed one and the added one: no other row has a new version.
        expect(changed).toHaveLength(2);
        expect(firstStoreGrants).toHaveLength(GRANTS_PER_STORE);
        expect(
          firstStoreGrants.find((grant: { principal: string }) => {
            return grant.principal === grantOf(GRANTS_PER_STORE - 1).principal;
          }),
        ).toBeUndefined();
        expect(
          firstStoreGrants.find(
            (grant: { principal: string; grantedVia: string }) => {
              return (
                grant.principal === grantOf(0).principal &&
                grant.grantedVia === "ACL: AllUsers"
              );
            },
          ),
        ).toMatchObject({ isPublic: true });
        expect(
          firstStoreGrants.find((grant: { principal: string }) => {
            return grant.principal === grantOf(1).principal;
          }),
        ).toMatchObject({ isExternal: true });
        expect(errorSpy).not.toHaveBeenCalled();
      });

      /*
       * A read of only the accounts whose changes made it due (#12625)
       * writes their stores alone: a store in another account keeps what
       * the last read of every account found, and so its issues.
       */
      test("a read of only some accounts writes their stores alone: another account's store and its access stay as the last read of every account left them (#12625)", async () => {
        const PAYMENTS: string = "666666666666";
        const SANDBOX: string = "777777777777";

        function readIn(
          accountNumber: string,
          posture: { publicRead: boolean; encryptedAtRest: boolean },
        ): CloudDataStoreRead {
          return {
            identity: {
              kind: DataStoreKind.AwsS3Bucket,
              name: `exports-${accountNumber}`,
              providerResourceId: `arn:aws:s3:::exports-${accountNumber}`,
              accountNumber,
              region: "us-east-1",
            },
            posture: { readAt: clock.toISOString(), ...posture },
            access: [
              grantOf(0, {
                principal: `arn:aws:iam::${accountNumber}:role/reader`,
              }),
            ],
          };
        }

        async function storeIdIn(accountNumber: string): Promise<string> {
          return (
            await database.query(
              `SELECT "_id"::text AS "_id" FROM "DataStore" WHERE "cloudAccountNumber" = $1`,
              [accountNumber],
            )
          )[0]._id;
        }

        // The day's read of every account: the sandbox's bucket is public, and not encrypted.
        expect(
          await record([
            readIn(PAYMENTS, { publicRead: false, encryptedAtRest: true }),
            readIn(SANDBOX, { publicRead: true, encryptedAtRest: false }),
          ]),
        ).toBe(2);

        const payments: string = await storeIdIn(PAYMENTS);
        const sandbox: string = await storeIdIn(SANDBOX);
        const stores: Map<string, string> = await versionsOf("DataStore");
        const grants: Map<string, string> = await versionsOf("DataStoreAccess");
        const sandboxBefore: Awaited<ReturnType<typeof storeRow>> =
          await storeRow(sandbox);

        // Three hours on, the payments account's bucket policy changes: that account alone is read.
        clock = new Date(T0.getTime() + 3 * 60 * MINUTE_IN_MS);

        expect(
          await record([
            readIn(PAYMENTS, { publicRead: true, encryptedAtRest: true }),
          ]),
        ).toBe(1);

        expect(changedRows(stores, await versionsOf("DataStore"))).toEqual([
          payments,
        ]);
        expect((await storeRow(payments)).posture).toMatchObject({
          publicRead: true,
        });
        // Not a row of the sandbox's bucket, nor of its access, is written.
        expect(
          changedRows(grants, await versionsOf("DataStoreAccess")),
        ).toEqual([]);
        expect(await storeRow(sandbox)).toEqual(sandboxBefore);
        expect(sandboxBefore).toMatchObject({
          isArchived: false,
          posture: { publicRead: true, encryptedAtRest: false },
        });
        expect(errorSpy).not.toHaveBeenCalled();
      });
    });

    describe("the projects a sweep is queued for (#12346)", () => {
      async function insertProject(
        deletedAt: Date | null = null,
      ): Promise<string> {
        const id: string = ObjectID.generate().toString();

        await database.query(
          `INSERT INTO "Project" ("_id", "deletedAt") VALUES ($1, $2)`,
          [id, deletedAt],
        );

        return id;
      }

      async function insertRow(
        table: string,
        project: string,
        columns: JSONObject = {},
      ): Promise<void> {
        const names: Array<string> = [
          "_id",
          "projectId",
          ...Object.keys(columns),
        ];
        const values: Array<unknown> = [
          ObjectID.generate().toString(),
          project,
          ...Object.values(columns),
        ];

        await database.query(
          `INSERT INTO "${table}" (${names
            .map((name: string): string => {
              return `"${name}"`;
            })
            .join(", ")}) VALUES (${values
            .map((_: unknown, index: number): string => {
              return `$${index + 1}`;
            })
            .join(", ")})`,
          values,
        );
      }

      test("a project with a store source, a store to keep, or security data to declare; never one that only sends telemetry", async () => {
        const listed: Array<string> = [];
        const left: Array<string> = [];

        const withConnection: string = await insertProject();
        await insertRow("CloudConnection", withConnection);
        listed.push(withConnection);

        for (const table of [
          "DatabaseServer",
          "SecurityEventConnection",
          "SecurityLogSource",
          "SecurityTelemetrySource",
          "DetectionRule",
          "NetworkDevice",
        ]) {
          const project: string = await insertProject();
          await insertRow(table, project);
          listed.push(project);
        }

        const withDatabaseNode: string = await insertProject();
        await insertRow("InventoryItem", withDatabaseNode, {
          entityType: EntityType.Database,
          isArchived: false,
        });
        listed.push(withDatabaseNode);

        const withBucket: string = await insertProject();
        await insertRow("CloudResource", withBucket, {
          cloudResourceType: "AWS::S3::Bucket",
          isArchived: false,
        });
        listed.push(withBucket);

        const withSweptStore: string = await insertProject();
        await insertRow("DataStore", withSweptStore, {
          kind: DataStoreKind.AwsS3Bucket,
          discoveredFrom: "Cloud inventory",
          isArchived: false,
        });
        listed.push(withSweptStore);

        const withDeclaredStore: string = await insertProject();
        await insertRow("DataStore", withDeclaredStore, {
          kind: DataStoreKind.SecurityEvents,
          discoveredFrom: DECLARED_STORE_DISCOVERED_FROM,
          isArchived: false,
        });
        listed.push(withDeclaredStore);

        // Only telemetry, and what was: nothing for a sweep to do.
        const telemetryOnly: string = await insertProject();
        await insertRow("DataStore", telemetryOnly, {
          kind: DataStoreKind.TelemetryLogs,
          discoveredFrom: "Telemetry",
          isArchived: false,
        });
        left.push(telemetryOnly);

        const archivedOnly: string = await insertProject();
        await insertRow("DataStore", archivedOnly, {
          kind: DataStoreKind.AwsS3Bucket,
          discoveredFrom: "Cloud inventory",
          isArchived: true,
        });
        left.push(archivedOnly);

        const readOnly: string = await insertProject();
        await insertRow("DataStore", readOnly, {
          kind: DataStoreKind.AwsS3Bucket,
          discoveredFrom: "Cloud read",
          isArchived: false,
        });
        left.push(readOnly);

        const otherNode: string = await insertProject();
        await insertRow("InventoryItem", otherNode, {
          entityType: EntityType.Service,
          isArchived: false,
        });
        left.push(otherNode);

        const otherResource: string = await insertProject();
        await insertRow("CloudResource", otherResource, {
          cloudResourceType: "AWS::SQS::Queue",
          isArchived: false,
        });
        left.push(otherResource);

        const deletedConnection: string = await insertProject();
        await insertRow("CloudConnection", deletedConnection, {
          deletedAt: T0,
        });
        left.push(deletedConnection);

        const deletedProject: string = await insertProject(T0);
        await insertRow("CloudConnection", deletedProject);
        left.push(deletedProject);

        left.push(await insertProject());

        const ids: Array<string> = (
          await DataSecurityRunner.listDiscoveryProjectIds()
        ).map(String);

        expect(ids).toEqual([...listed].sort());

        for (const project of left) {
          expect(ids).not.toContain(project);
        }
      });

      test("every project, however many: a page at a time", async () => {
        await database.query(
          `WITH projects AS (
             INSERT INTO "Project" ("_id") SELECT gen_random_uuid() FROM generate_series(1, $1) RETURNING "_id"
           )
           INSERT INTO "CloudConnection" ("_id", "projectId") SELECT gen_random_uuid(), "_id" FROM projects`,
          [DISCOVERY_PROJECTS_PAGE_SIZE * 2 + 5],
        );
        statementLog.statements = [];

        const ids: Array<ObjectID> =
          await DataSecurityRunner.listDiscoveryProjectIds();

        expect(ids).toHaveLength(DISCOVERY_PROJECTS_PAGE_SIZE * 2 + 5);
        expect(new Set(ids.map(String)).size).toBe(ids.length);
        expect(statementLog.rowStatements()).toHaveLength(3);
      });
    });

    describe("the projects the other schedules are queued for (#12149)", () => {
      async function insertProject(columns: JSONObject = {}): Promise<string> {
        const id: string = ObjectID.generate().toString();
        const all: JSONObject = {
          isBlocked: false,
          enableAutomaticDataSecurityAi: false,
          ...columns,
        };
        const names: Array<string> = ["_id", ...Object.keys(all)];

        await database.query(
          `INSERT INTO "Project" (${names
            .map((name: string): string => {
              return `"${name}"`;
            })
            .join(", ")}) VALUES (${names
            .map((_: string, index: number): string => {
              return `$${index + 1}`;
            })
            .join(", ")})`,
          [id, ...Object.values(all)],
        );

        return id;
      }

      async function insertRow(
        table: string,
        project: string,
        columns: JSONObject = {},
      ): Promise<void> {
        const names: Array<string> = [
          "_id",
          "projectId",
          ...Object.keys(columns),
        ];

        await database.query(
          `INSERT INTO "${table}" (${names
            .map((name: string): string => {
              return `"${name}"`;
            })
            .join(", ")}) VALUES (${names
            .map((_: string, index: number): string => {
              return `$${index + 1}`;
            })
            .join(", ")})`,
          [ObjectID.generate().toString(), project, ...Object.values(columns)],
        );
      }

      // `minutes` before the suite's clock, which the lists read as now.
      function seenAgo(minutes: number): Date {
        return new Date(clock.getTime() - minutes * MINUTE_IN_MS);
      }

      async function expectListed(
        list: () => Promise<Array<ObjectID>>,
        listed: Array<string>,
        left: Array<string>,
      ): Promise<void> {
        const ids: Array<string> = (await list()).map(String);

        expect(ids).toEqual([...listed].sort());

        for (const project of left) {
          expect(ids).not.toContain(project);
        }
      }

      test("the telemetry scan's: a served project scanning telemetry, with a service or a RUM application seen in the hour it reads", async () => {
        const listed: Array<string> = [];
        const left: Array<string> = [];

        const withService: string = await insertProject();
        await insertRow("Service", withService, { lastSeenAt: seenAgo(5) });
        listed.push(withService);

        const withApplication: string = await insertProject();
        await insertRow("RumApplication", withApplication, {
          lastSeenAt: seenAgo(30),
        });
        listed.push(withApplication);

        // Seen as the scan's hour began: its telemetry is in the hour read.
        const seenAnHourAgo: string = await insertProject({
          paymentProviderSubscriptionStatus: "active",
        });
        await insertRow("Service", seenAnHourAgo, { lastSeenAt: seenAgo(65) });
        listed.push(seenAnHourAgo);

        const scanOn: string = await insertProject();
        await insertRow("DataSecuritySetting", scanOn, {
          isTelemetryScanEnabled: true,
        });
        await insertRow("Service", scanOn, { lastSeenAt: seenAgo(1) });
        listed.push(scanOn);

        const seenYesterday: string = await insertProject();
        await insertRow("Service", seenYesterday, { lastSeenAt: seenAgo(120) });
        left.push(seenYesterday);

        const neverSeen: string = await insertProject();
        await insertRow("Service", neverSeen, { lastSeenAt: null });
        left.push(neverSeen);

        const deletedService: string = await insertProject();
        await insertRow("Service", deletedService, {
          lastSeenAt: seenAgo(5),
          deletedAt: seenAgo(1),
        });
        left.push(deletedService);

        const scanOff: string = await insertProject();
        await insertRow("DataSecuritySetting", scanOff, {
          isTelemetryScanEnabled: false,
        });
        await insertRow("Service", scanOff, { lastSeenAt: seenAgo(5) });
        left.push(scanOff);

        const blocked: string = await insertProject({ isBlocked: true });
        await insertRow("Service", blocked, { lastSeenAt: seenAgo(5) });
        left.push(blocked);

        const unpaid: string = await insertProject({
          paymentProviderSubscriptionStatus: "unpaid",
        });
        await insertRow("Service", unpaid, { lastSeenAt: seenAgo(5) });
        left.push(unpaid);

        const deletedProject: string = await insertProject({
          deletedAt: seenAgo(1),
        });
        await insertRow("Service", deletedProject, { lastSeenAt: seenAgo(5) });
        left.push(deletedProject);

        // Something Data Security watches, but no telemetry: nothing to scan.
        const storesOnly: string = await insertProject();
        await insertRow("DataStore", storesOnly, { isArchived: false });
        left.push(storesOnly);

        await expectListed(
          () => {
            return DataSecurityRunner.listTelemetryScanProjectIds();
          },
          listed,
          left,
        );
      });

      test("the evaluation's: a project with a store it evaluates, checks on", async () => {
        const listed: Array<string> = [];
        const left: Array<string> = [];

        const withStore: string = await insertProject();
        await insertRow("DataStore", withStore, { isArchived: false });
        listed.push(withStore);

        const checksOn: string = await insertProject();
        await insertRow("DataSecuritySetting", checksOn, {
          isConfigurationScanEnabled: true,
        });
        await insertRow("DataStore", checksOn, {
          kind: DataStoreKind.TelemetryLogs,
          isArchived: false,
        });
        listed.push(checksOn);

        const archivedOnly: string = await insertProject();
        await insertRow("DataStore", archivedOnly, { isArchived: true });
        left.push(archivedOnly);

        const deletedOnly: string = await insertProject();
        await insertRow("DataStore", deletedOnly, {
          isArchived: false,
          deletedAt: seenAgo(1),
        });
        left.push(deletedOnly);

        const checksOff: string = await insertProject();
        await insertRow("DataSecuritySetting", checksOff, {
          isConfigurationScanEnabled: false,
        });
        await insertRow("DataStore", checksOff, { isArchived: false });
        left.push(checksOff);

        const deletedProject: string = await insertProject({
          deletedAt: seenAgo(1),
        });
        await insertRow("DataStore", deletedProject, { isArchived: false });
        left.push(deletedProject);

        // A source of stores, but no store yet: discovery's, not the evaluation's.
        const connectionOnly: string = await insertProject();
        await insertRow("CloudConnection", connectionOnly);
        left.push(connectionOnly);

        await expectListed(
          () => {
            return DataSecurityRunner.listEvaluationProjectIds();
          },
          listed,
          left,
        );
      });

      test("OneUptime AI's runs': a project with OneUptime AI not turned off and automatic Data Security AI on", async () => {
        const on: string = await insertProject({
          enableAutomaticDataSecurityAi: true,
        });
        const aiOn: string = await insertProject({
          enableAi: true,
          enableAutomaticDataSecurityAi: true,
        });
        const off: string = await insertProject();
        const unset: string = await insertProject({
          enableAutomaticDataSecurityAi: null,
        });
        const aiOff: string = await insertProject({
          enableAi: false,
          enableAutomaticDataSecurityAi: true,
        });
        const deleted: string = await insertProject({
          enableAutomaticDataSecurityAi: true,
          deletedAt: seenAgo(1),
        });
        // Watched by Data Security, but OneUptime AI was never asked to act.
        const watchedOnly: string = await insertProject();
        await insertRow("DataStore", watchedOnly, { isArchived: false });

        await expectListed(
          () => {
            return DataSecurityRunner.listAutomaticAiProjectIds();
          },
          [on, aiOn],
          [off, unset, aiOff, deleted, watchedOnly],
        );
      });

      test("past 20,000 projects: every one of 20,005, a page at a time", async () => {
        await database.query(
          `INSERT INTO "Project" ("_id", "isBlocked", "enableAutomaticDataSecurityAi")
           SELECT gen_random_uuid(), false, true FROM generate_series(1, $1)`,
          [20_005],
        );
        statementLog.statements = [];

        const ids: Array<ObjectID> =
          await DataSecurityRunner.listAutomaticAiProjectIds();

        expect(ids).toHaveLength(20_005);
        expect(new Set(ids.map(String)).size).toBe(20_005);
        expect(statementLog.rowStatements()).toHaveLength(
          Math.ceil(20_005 / DISCOVERY_PROJECTS_PAGE_SIZE),
        );
      });
    });

    describe("the cloud connections Data Security judges due (#12626)", () => {
      const DAY_IN_MS: number = 24 * 60 * MINUTE_IN_MS;

      // An enabled AWS connection of the project reading configuration, as `columns` change it.
      async function insertConnection(
        columns: JSONObject = {},
      ): Promise<string> {
        const id: string = ObjectID.generate().toString();
        const all: JSONObject = {
          projectId: projectId.toString(),
          provider: CloudProvider.AWS,
          isEnabled: true,
          config: { dataSecurity: "configuration" },
          ...columns,
        };
        const names: Array<string> = ["_id", ...Object.keys(all)];

        await database.query(
          `INSERT INTO "CloudConnection" (${names
            .map((name: string): string => {
              return `"${name}"`;
            })
            .join(", ")}) VALUES (${names
            .map((_: string, index: number): string => {
              return `$${index + 1}`;
            })
            .join(", ")})`,
          [
            id,
            ...Object.values(all).map((value: unknown): unknown => {
              return value &&
                typeof value === "object" &&
                !(value instanceof Date)
                ? JSON.stringify(value)
                : value;
            }),
          ],
        );

        return id;
      }

      function idsOf(connections: Array<CloudConnection>): Array<string> {
        return connections
          .map((connection: CloudConnection): string => {
            return connection.id!.toString();
          })
          .sort();
      }

      async function dueIds(): Promise<Array<string>> {
        return (await DataSecurityRunner.dueConnections())
          .map((item: { cloudConnectionId: ObjectID }): string => {
            return item.cloudConnectionId.toString();
          })
          .sort();
      }

      // The statements that read the connections.
      function connectionReads(): Array<string> {
        return statementLog.rowStatements().filter((statement: string) => {
          return statement.includes('FROM "CloudConnection"');
        });
      }

      beforeEach(() => {
        // The change log holds no change: a connection is due when not read for a day.
        jest.spyOn(ChangeEventService, "executeQuery").mockResolvedValue({
          json: async () => {
            return { data: [] };
          },
        } as never);
      });

      test("an enabled connection of a project Data Security is on for; never one off, unset, unknown, disabled, deleted or of no project", async () => {
        const configuration: string = await insertConnection();
        const content: string = await insertConnection({
          projectId: otherProjectId.toString(),
          provider: CloudProvider.Azure,
          config: { dataSecurity: "content" },
        });
        const readSince: string = await insertConnection();
        const left: Array<string> = [
          await insertConnection({ config: { dataSecurity: "off" } }),
          await insertConnection({ config: {} }),
          await insertConnection({ config: null }),
          await insertConnection({ config: { dataSecurity: "Content" } }),
          await insertConnection({ config: { dataSecurity: true } }),
          await insertConnection({ config: { dataSecurity: ["content"] } }),
          await insertConnection({ isEnabled: false }),
          await insertConnection({ deletedAt: T0 }),
          await insertConnection({ projectId: null }),
        ];

        // Read an hour ago: not due again until a day after.
        await database.query(
          `INSERT INTO "DataSecurityScan" ("_id", "projectId", "cloudConnectionId", "kind", "startedAt")
           VALUES ($1, $2, $3, $4, $5)`,
          [
            ObjectID.generate().toString(),
            projectId.toString(),
            readSince,
            DataSecurityScanKind.Configuration,
            new Date(T0.getTime() - 60 * MINUTE_IN_MS),
          ],
        );

        const listed: Array<CloudConnection> =
          await DataSecurityRunner.listDataSecurityConnections();

        expect(idsOf(listed)).toEqual(
          [configuration, content, readSince].sort(),
        );

        const azure: CloudConnection = listed.find(
          (connection: CloudConnection): boolean => {
            return connection.id!.toString() === content;
          },
        )!;

        expect(azure.projectId!.toString()).toBe(otherProjectId.toString());
        expect(azure.provider).toBe(CloudProvider.Azure);

        // The same connections a page of two at a time: two statements.
        statementLog.statements = [];
        expect(
          idsOf(await DataSecurityRunner.listDataSecurityConnections(2)),
        ).toEqual([configuration, content, readSince].sort());
        expect(connectionReads()).toHaveLength(2);

        const due: Array<string> = await dueIds();

        expect(due).toEqual([configuration, content].sort());

        for (const id of [readSince, ...left]) {
          expect(due).not.toContain(id);
        }
      });

      test("past 5,000: 5,000 newer connections with Data Security off never hide the 5,003 it is on for; every one is due, a page at a time", async () => {
        // The connections Data Security reads, a day older than as many it does not.
        await database.query(
          `INSERT INTO "CloudConnection" ("_id", "projectId", "provider", "isEnabled", "config", "createdAt")
           SELECT gen_random_uuid(), $1, 'aws', true, '{"dataSecurity":"configuration"}'::jsonb, $2
           FROM generate_series(1, 5003)`,
          [projectId.toString(), new Date(T0.getTime() - DAY_IN_MS)],
        );
        await database.query(
          `INSERT INTO "CloudConnection" ("_id", "projectId", "provider", "isEnabled", "config", "createdAt")
           SELECT gen_random_uuid(), $1, 'aws', true, '{"dataSecurity":"off"}'::jsonb, $2
           FROM generate_series(1, 5000)`,
          [projectId.toString(), T0],
        );
        statementLog.statements = [];

        const due: Array<string> = await dueIds();

        expect(due).toHaveLength(5_003);
        expect(new Set(due).size).toBe(5_003);
        // Five full pages of the connections it is on for and a short one: none off.
        expect(DATA_SECURITY_CONNECTIONS_PAGE_SIZE).toBe(1_000);
        expect(connectionReads()).toHaveLength(6);
      });

      /*
       * A read of only the accounts whose changes made it due (#12625),
       * written as readConnection writes its scan: each account it read
       * waits on it, and it never stands for the day's read of every one.
       */
      describe("a read of only some accounts (#12625)", () => {
        const FIRST: string = "111111111111";
        const SECOND: string = "222222222222";
        const HOUR_IN_MS: number = 60 * MINUTE_IN_MS;

        // A configuration read of a connection, `hoursAgo` before now: of every account, or of only `accountScope`.
        async function readOf(data: {
          connection: string;
          hoursAgo: number;
          accountScope?: Array<string> | undefined;
          status?: DataSecurityScanStatus | undefined;
          kind?: DataSecurityScanKind | undefined;
        }): Promise<string> {
          const scan: DataSecurityScan = new DataSecurityScan();
          scan.projectId = projectId;
          scan.cloudConnectionId = new ObjectID(data.connection);
          scan.kind = data.kind || DataSecurityScanKind.Configuration;
          scan.status = data.status || DataSecurityScanStatus.Succeeded;
          scan.startedAt = new Date(T0.getTime() - data.hoursAgo * HOUR_IN_MS);

          if (data.accountScope) {
            scan.accountScope = data.accountScope;
          }

          const saved: DataSecurityScan = await database
            .getRepository(DataSecurityScan)
            .save(scan);

          return saved.id!.toString();
        }

        // The change log's newest change of each account named, in the project.
        function changedIn(
          changes: Array<{ accountId: string; hoursAgo: number }>,
        ): void {
          jest.spyOn(ChangeEventService, "executeQuery").mockResolvedValue({
            json: async () => {
              return {
                data: changes.map(
                  (change: { accountId: string; hoursAgo: number }) => {
                    return {
                      projectId: projectId.toString(),
                      cloudProvider: CloudProvider.AWS,
                      cloudAccountId: change.accountId,
                      changedAtInMs: String(
                        T0.getTime() - change.hoursAgo * HOUR_IN_MS,
                      ),
                    };
                  },
                ),
              };
            },
          } as never);
        }

        async function due(): Promise<Array<string>> {
          return (await DataSecurityRunner.dueConnections())
            .map((read: DataSecurityConnectionRead): string => {
              return `${read.cloudConnectionId.toString()} ${
                read.accountIds?.join(" ") || "every account"
              }`;
            })
            .sort();
        }

        test("the statement answers a row per connection for its reads of every account, and a row per account its reads of some read, each the newest", async () => {
          const connection: string = await insertConnection();
          const scopedOnly: string = await insertConnection();

          await readOf({ connection, hoursAgo: 10 });
          // A failed read counts as a read, as it always has.
          await readOf({
            connection,
            hoursAgo: 5,
            status: DataSecurityScanStatus.Failed,
          });
          await readOf({ connection, hoursAgo: 3, accountScope: [FIRST] });
          await readOf({
            connection,
            hoursAgo: 1,
            accountScope: [FIRST, SECOND],
          });
          // Before the day: not there.
          await readOf({ connection, hoursAgo: 30, accountScope: [SECOND] });
          // Not a configuration read: not there.
          await readOf({
            connection,
            hoursAgo: 0.5,
            accountScope: [SECOND],
            kind: DataSecurityScanKind.Content,
          });
          // Deleted: not there.
          const deleted: string = await readOf({
            connection,
            hoursAgo: 0.2,
            accountScope: [FIRST],
          });
          await database.query(
            `UPDATE "DataSecurityScan" SET "deletedAt" = $2 WHERE "_id" = $1`,
            [deleted, T0],
          );
          await readOf({
            connection: scopedOnly,
            hoursAgo: 2,
            accountScope: [SECOND],
          });

          const rows: Array<{
            cloudConnectionId: string;
            accountId: string | null;
            lastReadAt: Date;
          }> = await database.query(LAST_CONFIGURATION_READS_STATEMENT, [
            DataSecurityScanKind.Configuration,
            new Date(T0.getTime() - DAY_IN_MS),
          ]);

          expect(
            rows
              .map(
                (row: {
                  cloudConnectionId: string;
                  accountId: string | null;
                  lastReadAt: Date;
                }): string => {
                  return `${row.cloudConnectionId} ${
                    row.accountId === null ? "every account" : row.accountId
                  } ${(T0.getTime() - new Date(row.lastReadAt).getTime()) / HOUR_IN_MS}h`;
                },
              )
              .sort(),
          ).toEqual(
            [
              `${connection} every account 5h`,
              `${connection} ${FIRST} 1h`,
              `${connection} ${SECOND} 1h`,
              `${scopedOnly} ${SECOND} 2h`,
            ].sort(),
          );
        });

        test("an account read alone an hour ago waits on that read; one read only with every account is read now, alone", async () => {
          const connection: string = await insertConnection();

          await readOf({ connection, hoursAgo: 10 });
          await readOf({ connection, hoursAgo: 1, accountScope: [FIRST] });
          changedIn([
            { accountId: FIRST, hoursAgo: 0.5 },
            { accountId: SECOND, hoursAgo: 0.5 },
          ]);

          expect(await due()).toEqual([`${connection} ${SECOND}`]);

          // Three hours on, the first account's read is old enough too.
          clock = new Date(T0.getTime() + 2 * HOUR_IN_MS);
          expect(await due()).toEqual([`${connection} ${FIRST} ${SECOND}`]);
        });

        test("reads of only some accounts in the last day are no read of every account: every account is read", async () => {
          const connection: string = await insertConnection();

          await readOf({ connection, hoursAgo: 2, accountScope: [FIRST] });
          await readOf({
            connection,
            hoursAgo: 4,
            accountScope: [FIRST, SECOND],
          });
          changedIn([]);

          expect(await due()).toEqual([`${connection} every account`]);
        });
      });
    });
  },
);
