import Entities from "../../../Models/DatabaseModels/Index";
import TelemetrySourceMap from "../../../Models/DatabaseModels/TelemetrySourceMap";
import TelemetrySourceMapContent from "../../../Models/DatabaseModels/TelemetrySourceMapContent";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import DatabaseService from "../../../Server/Services/DatabaseService";
import TelemetrySourceMapService from "../../../Server/Services/TelemetrySourceMapService";
import logger from "../../../Server/Utils/Logger";
import OlderRowsPurge from "../../../Server/Utils/Retention/OlderRowsPurge";
import SoftDeletedRowsPurge from "../../../Server/Utils/Retention/SoftDeletedRowsPurge";
import SourceMapStorage from "../../../Server/Utils/Telemetry/SourceMapStorage";
import ObjectID from "../../../Types/ObjectID";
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
import { DataSource, EntityMetadata } from "typeorm";
import { ColumnMetadata } from "typeorm/metadata/ColumnMetadata";
import { IndexMetadata } from "typeorm/metadata/IndexMetadata";

/*
 * A DELETE OF SOURCE MAPS REMOVES THE MAPS ITS HOOK READ, ON POSTGRES.
 *
 * TelemetrySourceMapService.onBeforeDelete reads the maps a delete removes,
 * to forget the JSON they name once no map names it (#12293), and holds the
 * delete to them. It read them with a find of the delete's query as
 * OneUptime - not as the delete reads them (findRowsAndHoldDeleteToThem,
 * which the DeleteChecksReadHeldRows guard holds every hook to) - and held
 * the delete to what that found:
 *
 *   - a find leaves out soft-deleted rows, so a hard delete was held to none
 *     of the soft-deleted maps it was there to purge: the purge of
 *     soft-deleted rows deleted none of them, ever, and the age purge
 *     skipped them;
 *   - the find did not keep to the project a delete made as OneUptime in a
 *     project names, as the delete itself does (DeletePermission): its
 *     window filled with another project's maps, and the delete, held to
 *     those and then kept to its project, deleted none.
 *
 * Here on real TelemetrySourceMap and TelemetrySourceMapContent tables,
 * made from the models in a schema of their own that is dropped
 * afterwards. Every row is synthetic.
 *
 * Opt in with RUN_POSTGRES_SOURCE_MAP_DELETE_TESTS=true against any
 * Postgres, e.g. from packages/Common:
 *
 *   RUN_POSTGRES_SOURCE_MAP_DELETE_TESTS=true \
 *   SOURCE_MAP_DELETE_TEST_DATABASE_HOST=127.0.0.1 \
 *   SOURCE_MAP_DELETE_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=password \
 *   node node_modules/.bin/jest --runInBand \
 *     Tests/Server/Services/TelemetrySourceMapDeletesPostgres.test.ts --forceExit
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_SOURCE_MAP_DELETE_TESTS"] === "true"
    ? describe
    : describe.skip;

const DAY_IN_MS: number = 24 * 60 * 60 * 1000;

// The audit log's part of a delete (DatabaseService), stubbed below.
interface AuditOfDelete {
  readRelatedIdsOfAuditSnapshot: () => Promise<void>;
  recordDeleteInAuditLog: () => Promise<void>;
}

describePostgres(
  "a delete of source maps removes the maps its hook read",
  () => {
    const SCHEMA: string = `source_map_deletes_${ObjectID.generate()
      .toString()
      .split("-")
      .join("")}`;
    const PROJECT_ID: ObjectID = ObjectID.generate();
    const OTHER_PROJECT_ID: ObjectID = ObjectID.generate();
    const SERVICE_ID: ObjectID = ObjectID.generate();
    const OTHER_SERVICE_ID: ObjectID = ObjectID.generate();

    let database: DataSource;

    // A model's table: its columns as TypeORM types them, and its unique indexes.
    async function createTable(
      model: typeof TelemetrySourceMap | typeof TelemetrySourceMapContent,
    ): Promise<void> {
      const metadata: EntityMetadata = database.getMetadata(model);
      const columns: Map<string, string> = new Map<string, string>();

      for (const column of metadata.columns as Array<ColumnMetadata>) {
        if (columns.has(column.databaseName)) {
          continue;
        }

        let definition: string = database.driver.normalizeType(column);

        if (column.length) {
          definition += `(${column.length})`;
        }

        if (column.isArray) {
          definition += "[]";
        }

        if (column.isPrimary) {
          definition += " PRIMARY KEY DEFAULT gen_random_uuid()";
        } else if (column.isCreateDate || column.isUpdateDate) {
          definition += " NOT NULL DEFAULT now()";
        } else if (column.isVersion) {
          definition += " NOT NULL DEFAULT 1";
        }

        columns.set(column.databaseName, definition);
      }

      await database.query(
        `CREATE TABLE "${metadata.tableName}" (${Array.from(columns.entries())
          .map(([name, definition]: [string, string]): string => {
            return `"${name}" ${definition}`;
          })
          .join(", ")})`,
      );

      for (const index of metadata.indices.filter(
        (each: IndexMetadata): boolean => {
          return each.isUnique;
        },
      )) {
        await database.query(
          `CREATE UNIQUE INDEX ON "${metadata.tableName}" (${index.columns
            .map((column: ColumnMetadata): string => {
              return `"${column.databaseName}"`;
            })
            .join(", ")})`,
        );
      }
    }

    /*
     * A map, and the JSON it names kept for its service, as an upload leaves
     * them - made `createdDaysAgo` days ago, soft deleted `deletedDaysAgo`
     * days ago when that is given.
     */
    async function insertMap(data: {
      projectId?: ObjectID;
      serviceId?: ObjectID;
      release: string;
      json: string;
      createdDaysAgo?: number;
      createdMinutesAgo?: number;
      deletedDaysAgo?: number;
    }): Promise<string> {
      const id: string = ObjectID.generate().toString();
      const projectId: ObjectID = data.projectId || PROJECT_ID;
      const serviceId: ObjectID = data.serviceId || SERVICE_ID;
      const contentHash: string = SourceMapStorage.hashOf(data.json);
      const createdAt: Date = new Date(
        Date.now() -
          (data.createdDaysAgo || 0) * DAY_IN_MS -
          (data.createdMinutesAgo || 0) * 60 * 1000,
      );

      await database.query(
        `INSERT INTO "TelemetrySourceMap"
        ("_id", "projectId", "serviceId", "serviceVersion", "bundlePath", "contentHash", "sizeInBytes", "createdAt", "deletedAt")
       VALUES ($1, $2, $3, $4, 'assets/main.abc123.js', $5, $6, $7, $8)`,
        [
          id,
          projectId.toString(),
          serviceId.toString(),
          data.release,
          contentHash,
          Buffer.byteLength(data.json, "utf8"),
          createdAt,
          data.deletedDaysAgo === undefined
            ? null
            : new Date(Date.now() - data.deletedDaysAgo * DAY_IN_MS),
        ],
      );

      await database.query(
        `INSERT INTO "TelemetrySourceMapContent"
        ("_id", "projectId", "serviceId", "contentHash", "sizeInBytes", "compressedContent")
       VALUES ($1, $2, $3, $4, $5, $6)
       ON CONFLICT DO NOTHING`,
        [
          ObjectID.generate().toString(),
          projectId.toString(),
          serviceId.toString(),
          contentHash,
          Buffer.byteLength(data.json, "utf8"),
          await SourceMapStorage.compress(data.json),
        ],
      );

      return id;
    }

    // The maps left, soft-deleted ones included, by id.
    async function mapsLeft(): Promise<Array<string>> {
      const rows: Array<{ id: string }> = await database.query(
        `SELECT "_id" AS "id" FROM "TelemetrySourceMap" ORDER BY "_id"`,
      );

      return rows.map((row: { id: string }): string => {
        return row.id;
      });
    }

    // The JSON left, by hash.
    async function jsonLeft(): Promise<Array<string>> {
      const rows: Array<{ hash: string }> = await database.query(
        `SELECT "contentHash" AS "hash" FROM "TelemetrySourceMapContent" ORDER BY "contentHash"`,
      );

      return rows.map((row: { hash: string }): string => {
        return row.hash;
      });
    }

    function sorted(values: Array<string>): Array<string> {
      return [...values].sort();
    }

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["SOURCE_MAP_DELETE_TEST_DATABASE_HOST"] || "localhost",
        port: Number(
          process.env["SOURCE_MAP_DELETE_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["SOURCE_MAP_DELETE_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema: SCHEMA,
        synchronize: false,
        extra: { options: `-c search_path=${SCHEMA}`, max: 4 },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${SCHEMA}"`);
      await createTable(TelemetrySourceMap);
      await createTable(TelemetrySourceMapContent);
    }, 120_000);

    afterAll(async () => {
      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${SCHEMA}" CASCADE`);
        await database.destroy();
      }
    });

    beforeEach(async () => {
      await database.query(
        `TRUNCATE "TelemetrySourceMap", "TelemetrySourceMapContent"`,
      );

      for (const level of ["debug", "info", "warn", "error"] as const) {
        jest.spyOn(logger, level).mockImplementation((() => {
          return undefined;
        }) as never);
      }

      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database);
      jest
        .spyOn(DatabaseService.prototype, "onTriggerRealtime")
        .mockResolvedValue(undefined as never);
      jest
        .spyOn(DatabaseService.prototype, "onTriggerWorkflow")
        .mockResolvedValue(undefined as never);

      /*
       * A delete's audit log entry reads the projects and services its maps
       * name, which this schema does not have: left out, as nothing here
       * is about the audit log.
       */
      jest
        .spyOn(
          DatabaseService.prototype as unknown as AuditOfDelete,
          "readRelatedIdsOfAuditSnapshot",
        )
        .mockResolvedValue(undefined);
      jest
        .spyOn(
          DatabaseService.prototype as unknown as AuditOfDelete,
          "recordDeleteInAuditLog",
        )
        .mockResolvedValue(undefined);
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    test("the purge of soft-deleted rows deletes a map soft deleted 40 days ago, and the JSON only it named", async () => {
      const live: string = await insertMap({ release: "1.0.0", json: "{1}" });
      await insertMap({ release: "0.9.0", json: "{0}", deletedDaysAgo: 40 });
      // Soft deleted within the 30 days: kept, to be undone.
      const recent: string = await insertMap({
        release: "0.8.0",
        json: "{8}",
        deletedDaysAgo: 5,
      });

      expect(
        SoftDeletedRowsPurge.isPurgedOnThisInstall(
          TelemetrySourceMapService,
          true,
        ),
      ).toBe(true);
      expect(
        await SoftDeletedRowsPurge.purgeBatch(TelemetrySourceMapService),
      ).toBe(1);

      expect(await mapsLeft()).toEqual(sorted([live, recent]));
      expect(await jsonLeft()).toEqual(
        sorted([
          SourceMapStorage.hashOf("{1}"),
          SourceMapStorage.hashOf("{8}"),
        ]),
      );
    });

    test("the age purge deletes the maps past their age, soft-deleted ones too", async () => {
      // The maps age out by createdAt (SOURCE_MAP_RETENTION_DAYS).
      expect(OlderRowsPurge.isPurged(TelemetrySourceMapService)).toBe(true);

      await insertMap({
        release: "0.1.0",
        json: "{a}",
        createdDaysAgo: 10_000,
      });
      await insertMap({
        release: "0.2.0",
        json: "{b}",
        createdDaysAgo: 10_000,
        deletedDaysAgo: 3,
      });
      const young: string = await insertMap({ release: "2.0.0", json: "{c}" });

      expect(await OlderRowsPurge.purgeBatch(TelemetrySourceMapService)).toBe(
        2,
      );

      expect(await mapsLeft()).toEqual([young]);
      expect(await jsonLeft()).toEqual([SourceMapStorage.hashOf("{c}")]);
    });

    test("a delete as OneUptime in a project, by a query that names no project, deletes that project's maps - not none, for another project's newer ones in its window", async () => {
      await insertMap({
        release: "3.0.0",
        json: "{ours}",
        createdMinutesAgo: 60,
      });
      // Newer, so first in the delete's window: another project's, same release.
      const theirs: string = await insertMap({
        projectId: OTHER_PROJECT_ID,
        serviceId: OTHER_SERVICE_ID,
        release: "3.0.0",
        json: "{theirs}",
      });

      const deleted: number = await TelemetrySourceMapService.deleteBy({
        query: { serviceVersion: "3.0.0" },
        limit: 1,
        skip: 0,
        props: { isRoot: true, tenantId: PROJECT_ID },
      });

      expect(deleted).toBe(1);
      expect(await mapsLeft()).toEqual([theirs]);
      expect(await jsonLeft()).toEqual([SourceMapStorage.hashOf("{theirs}")]);
    });

    test("a delete of one map by its id deletes it and forgets its JSON, and keeps JSON another map names", async () => {
      const first: string = await insertMap({ release: "4.0.0", json: "{s}" });
      const second: string = await insertMap({ release: "4.1.0", json: "{s}" });

      expect(
        await TelemetrySourceMapService.deleteOneById({
          id: new ObjectID(first),
          props: { isRoot: true },
        }),
      ).toBe(1);

      expect(await mapsLeft()).toEqual([second]);
      expect(await jsonLeft()).toEqual([SourceMapStorage.hashOf("{s}")]);

      await TelemetrySourceMapService.deleteOneById({
        id: new ObjectID(second),
        props: { isRoot: true },
      });

      expect(await mapsLeft()).toEqual([]);
      expect(await jsonLeft()).toEqual([]);
    });
  },
);
