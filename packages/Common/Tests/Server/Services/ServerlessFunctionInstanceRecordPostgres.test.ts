import Entities from "../../../Models/DatabaseModels/Index";
import ServerlessFunctionInstance from "../../../Models/DatabaseModels/ServerlessFunctionInstance";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import DatabaseService from "../../../Server/Services/DatabaseService";
import ServerlessFunctionInstanceService, {
  INSTANCE_RESIGHTING_WINDOW_MINUTES,
} from "../../../Server/Services/ServerlessFunctionInstanceService";
import logger from "../../../Server/Utils/Logger";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import { statementsSentBy } from "../TestingUtils/Postgres/ClaimRowLocks";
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
import type { SpyInstance } from "jest-mock";
import { DataSource, EntityMetadata } from "typeorm";
import { ColumnMetadata } from "typeorm/metadata/ColumnMetadata";
import { IndexMetadata } from "typeorm/metadata/IndexMetadata";

/*
 * A SERVERLESS FUNCTION INSTANCE, RECORDED IN ONE STATEMENT, ON POSTGRES
 * (#12387).
 *
 * Ingest records every warm environment (faas.instance) of every function
 * behind a 5-minute fence for each. recordInstance read the row through the
 * ORM, then updated it through the ORM's update (or created it through its
 * create); it is now one INSERT ... ON CONFLICT on the table's unique index.
 * Run here through the service against a real table, and counted in what
 * Postgres says - the statements sent, and each row's xmin, which every new
 * version of a row changes:
 *
 *   - a first sighting is a row, made in one statement, stamped as the
 *     ORM's create stamped it (version 1, created by OneUptime itself);
 *   - a re-sighting within INSTANCE_RESIGHTING_WINDOW_MINUTES writes
 *     nothing - the row keeps its version - and a later one moves
 *     lastSeenAt, updatedAt and version on, in one statement;
 *   - three workers that see a new instance at once make one row, and none
 *     of them fails;
 *   - a name longer than its column is kept, clamped;
 *   - the stale sweep prunes what it did before;
 *   - the ORM's read and update it replaces, counted the same way.
 *
 * The table is made from the model, in a schema of its own that is dropped
 * afterwards: its columns as TypeORM types them (lengths and NOT NULL
 * included, without the foreign keys), and its unique index. Every row is
 * synthetic.
 *
 * Opt in with RUN_POSTGRES_SERVERLESS_INSTANCE_TESTS=true against any
 * Postgres, e.g. from packages/Common:
 *
 *   RUN_POSTGRES_SERVERLESS_INSTANCE_TESTS=true \
 *   SERVERLESS_INSTANCE_TEST_DATABASE_HOST=127.0.0.1 \
 *   SERVERLESS_INSTANCE_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=password \
 *   node node_modules/.bin/jest --runInBand \
 *     Tests/Server/Services/ServerlessFunctionInstanceRecordPostgres.test.ts --forceExit
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_SERVERLESS_INSTANCE_TESTS"] === "true"
    ? describe
    : describe.skip;

const TABLE: string = "ServerlessFunctionInstance";

// Transaction control, as TypeORM sends it.
const TRANSACTION_CONTROL: RegExp =
  /^\s*(START TRANSACTION|BEGIN|COMMIT|ROLLBACK)\b/i;

interface InstanceRow {
  instanceName: string;
  lastSeenAt: Date;
  updatedAt: Date;
  version: number;
  createdByActorType: string | null;
  xmin: string;
}

describePostgres(
  "a serverless function instance, recorded in one statement (#12387)",
  () => {
    const SCHEMA: string = `serverless_instances_${ObjectID.generate()
      .toString()
      .split("-")
      .join("")}`;

    const PROJECT_ID: ObjectID = ObjectID.generate();
    const FUNCTION_ID: ObjectID = ObjectID.generate();

    let database: DataSource;
    let warn: SpyInstance<typeof logger.warn>;

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["SERVERLESS_INSTANCE_TEST_DATABASE_HOST"] || "localhost",
        port: Number(
          process.env["SERVERLESS_INSTANCE_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["SERVERLESS_INSTANCE_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema: SCHEMA,
        synchronize: false,
        extra: { options: `-c search_path=${SCHEMA}`, max: 4 },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${SCHEMA}"`);

      // The model's columns, typed as TypeORM types them, without the foreign keys.
      const metadata: EntityMetadata = database.getMetadata(
        ServerlessFunctionInstance,
      );
      const columns: Map<string, string> = new Map<string, string>();

      for (const column of metadata.columns as Array<ColumnMetadata>) {
        if (columns.has(column.databaseName)) {
          continue;
        }

        let definition: string = database.driver.normalizeType(column);

        if (column.length) {
          definition += `(${column.length})`;
        }

        if (column.isPrimary) {
          definition += " PRIMARY KEY DEFAULT gen_random_uuid()";
        } else {
          if (!column.isNullable) {
            definition += " NOT NULL";
          }

          if (column.isCreateDate || column.isUpdateDate) {
            definition += " DEFAULT now()";
          }
        }

        columns.set(column.databaseName, definition);
      }

      await database.query(
        `CREATE TABLE "${TABLE}" (${Array.from(columns.entries())
          .map(([name, definition]: [string, string]): string => {
            return `"${name}" ${definition}`;
          })
          .join(", ")})`,
      );

      // Its unique index: what the statement's ON CONFLICT names.
      const uniqueIndexes: Array<IndexMetadata> = metadata.indices.filter(
        (index: IndexMetadata): boolean => {
          return index.isUnique;
        },
      );

      expect(
        uniqueIndexes.map((index: IndexMetadata): Array<string> => {
          return index.columns.map((column: ColumnMetadata): string => {
            return column.databaseName;
          });
        }),
      ).toEqual([["projectId", "serverlessFunctionId", "instanceName"]]);

      for (const index of uniqueIndexes) {
        await database.query(
          `CREATE UNIQUE INDEX ON "${TABLE}" (${index.columns
            .map((column: ColumnMetadata): string => {
              return `"${column.databaseName}"`;
            })
            .join(", ")})`,
        );
      }

      expect(
        (await database.query("SELECT current_schema()"))[0].current_schema,
      ).toBe(SCHEMA);
    }, 120_000);

    afterAll(async () => {
      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${SCHEMA}" CASCADE`);
        await database.destroy();
      }
    });

    beforeEach(async () => {
      await database.query(`TRUNCATE "${TABLE}"`);

      warn = jest.spyOn(logger, "warn").mockImplementation((() => {
        return undefined;
      }) as never);

      for (const level of ["debug", "info", "error"] as const) {
        jest.spyOn(logger, level).mockImplementation((() => {
          return undefined;
        }) as never);
      }

      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database);
      // The ORM's update, run below for comparison, tells no one.
      jest
        .spyOn(DatabaseService.prototype, "onTriggerRealtime")
        .mockResolvedValue(undefined as never);
      jest
        .spyOn(DatabaseService.prototype, "onTriggerWorkflow")
        .mockResolvedValue(undefined as never);
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    async function rows(
      functionId: ObjectID = FUNCTION_ID,
    ): Promise<Array<InstanceRow>> {
      return await database.query(
        `SELECT "instanceName", "lastSeenAt", "updatedAt", "version",
            "createdByActorType", xmin::text AS "xmin"
          FROM "${TABLE}"
          WHERE "serverlessFunctionId" = $1
          ORDER BY "instanceName"`,
        [functionId.toString()],
      );
    }

    async function only(): Promise<InstanceRow> {
      const found: Array<InstanceRow> = await rows();
      expect(found).toHaveLength(1);
      return found[0]!;
    }

    async function record(
      instanceName: string,
      ids: { projectId?: ObjectID; functionId?: ObjectID } = {},
    ): Promise<Array<string>> {
      const { statements } = await statementsSentBy(async (): Promise<void> => {
        await ServerlessFunctionInstanceService.recordInstance({
          projectId: ids.projectId || PROJECT_ID,
          serverlessFunctionId: ids.functionId || FUNCTION_ID,
          instanceName: instanceName,
        });
      });
      return statements;
    }

    // Moves a row's last sighting (and its updatedAt) into the past, as time passing would.
    async function seenAgo(
      instanceName: string,
      seconds: number,
    ): Promise<void> {
      await database.query(
        `UPDATE "${TABLE}"
          SET "lastSeenAt" = now() - make_interval(secs => $2::int),
            "updatedAt" = now() - make_interval(secs => $2::int)
          WHERE "instanceName" = $1`,
        [instanceName, seconds],
      );
    }

    const WINDOW_SECONDS: number = INSTANCE_RESIGHTING_WINDOW_MINUTES * 60;

    test("a first sighting is a row, made in one statement and stamped as the ORM's create stamped it", async () => {
      const before: number = Date.now();

      const statements: Array<string> = await record("instance-a");

      expect(statements).toHaveLength(1);
      expect(statements[0]).toMatch(
        /^\s*INSERT INTO "ServerlessFunctionInstance"/,
      );

      const row: InstanceRow = await only();
      expect(row.instanceName).toBe("instance-a");
      expect(row.version).toBe(1);
      expect(row.createdByActorType).toBe("System");
      expect(new Date(row.lastSeenAt).getTime()).toBeGreaterThanOrEqual(
        before - 1000,
      );
      expect(new Date(row.lastSeenAt).getTime()).toBeLessThanOrEqual(
        Date.now() + 1000,
      );
      expect(warn).not.toHaveBeenCalled();
    });

    test("a re-sighting within the window writes nothing: the row keeps its version", async () => {
      await record("instance-a");
      await seenAgo("instance-a", WINDOW_SECONDS - 10);
      const before: InstanceRow = await only();

      const statements: Array<string> = await record("instance-a");
      const after: InstanceRow = await only();

      expect(statements).toHaveLength(1);
      expect(after.xmin).toBe(before.xmin);
      expect(after.version).toBe(before.version);
      expect(new Date(after.lastSeenAt).getTime()).toBe(
        new Date(before.lastSeenAt).getTime(),
      );
      expect(warn).not.toHaveBeenCalled();
    });

    test("a re-sighting after the window moves lastSeenAt, updatedAt and version on, in one statement", async () => {
      await record("instance-a");
      await seenAgo("instance-a", WINDOW_SECONDS + 10);
      const before: InstanceRow = await only();

      const statements: Array<string> = await record("instance-a");
      const after: InstanceRow = await only();

      expect(statements).toHaveLength(1);
      expect(after.xmin).not.toBe(before.xmin);
      expect(after.version).toBe(before.version + 1);
      expect(new Date(after.lastSeenAt).getTime()).toBeGreaterThan(
        new Date(before.lastSeenAt).getTime() + WINDOW_SECONDS * 1000,
      );
      expect(new Date(after.updatedAt).getTime()).toBeGreaterThan(
        new Date(before.updatedAt).getTime(),
      );
      // Still created by OneUptime itself: an update does not restamp it.
      expect(after.createdByActorType).toBe("System");
    });

    test("an instance sighted all along is written once per window, however often it is sighted", async () => {
      await record("instance-a");
      const versions: Array<number> = [];

      /*
       * Six sightings 90 seconds apart, as if the fence let every batch
       * through (Redis unavailable): time passing is the row's last
       * sighting moved 90 seconds into the past before each.
       */
      for (let sighting: number = 1; sighting <= 6; sighting++) {
        await database.query(
          `UPDATE "${TABLE}" SET "lastSeenAt" = "lastSeenAt" - interval '90 seconds'
            WHERE "instanceName" = 'instance-a'`,
        );
        await record("instance-a");
        versions.push((await only()).version);
      }

      /*
       * Written again only when its last sighting was over 4 minutes old:
       * at the third (270 seconds) and the sixth.
       */
      expect(versions).toEqual([1, 1, 2, 2, 2, 3]);
    });

    test("three workers that see a new instance at once make one row, and none of them fails", async () => {
      await Promise.all([
        record("instance-b"),
        record("instance-b"),
        record("instance-b"),
      ]);

      const row: InstanceRow = await only();
      expect(row.instanceName).toBe("instance-b");
      expect(warn).not.toHaveBeenCalled();
    });

    test("one function's instances are rows of their own, and a name another function or project has is a row of its own", async () => {
      const otherFunction: ObjectID = ObjectID.generate();
      const otherProject: ObjectID = ObjectID.generate();

      await record("instance-a");
      await record("instance-b");
      await record("instance-a", { functionId: otherFunction });
      await record("instance-a", {
        projectId: otherProject,
        functionId: FUNCTION_ID,
      });

      expect(
        (await rows()).map((row: InstanceRow): string => {
          return row.instanceName;
        }),
      ).toEqual(["instance-a", "instance-a", "instance-b"]);
      expect(await rows(otherFunction)).toHaveLength(1);

      const total: Array<{ count: string }> = await database.query(
        `SELECT count(*)::text AS "count" FROM "${TABLE}"`,
      );
      expect(total[0]!.count).toBe("4");
    });

    test("a name longer than its column is kept, clamped, where the ORM's create refused it", async () => {
      const longName: string = "2026/12/03/[$LATEST]" + "f".repeat(120);

      // The ORM's create refused it, and the instance was never listed.
      await expect(recordThroughTheOrm(longName)).rejects.toThrow();
      expect(await rows()).toEqual([]);

      await record(longName);

      const row: InstanceRow = await only();
      expect(row.instanceName).toBe(longName.substring(0, 100));
      expect(warn).not.toHaveBeenCalled();

      // The same long name seen again is the same row.
      await seenAgo(row.instanceName, WINDOW_SECONDS + 10);
      await record(longName);
      expect((await only()).version).toBe(2);
    });

    test("the stale sweep prunes an instance recorded this way, and keeps a live one", async () => {
      await record("instance-gone");
      await record("instance-live");
      await seenAgo("instance-gone", 20 * 60);

      const pruned: number =
        await ServerlessFunctionInstanceService.deleteStaleForFunctions([
          {
            serverlessFunctionId: FUNCTION_ID,
            olderThan:
              ServerlessFunctionInstanceService.getStaleThresholdDate(),
          },
        ]);

      expect(pruned).toBe(1);
      expect(
        (await rows()).map((row: InstanceRow): string => {
          return row.instanceName;
        }),
      ).toEqual(["instance-live"]);
    });

    // What recordInstance did before #12387: a read, then the ORM's create or update.
    async function recordThroughTheOrm(
      instanceName: string,
    ): Promise<Array<string>> {
      const { statements } = await statementsSentBy(async (): Promise<void> => {
        const existing: ServerlessFunctionInstance | null =
          await ServerlessFunctionInstanceService.findOneBy({
            query: {
              projectId: PROJECT_ID,
              serverlessFunctionId: FUNCTION_ID,
              instanceName: instanceName,
            },
            select: { _id: true },
            props: { isRoot: true },
          });

        if (existing && existing._id) {
          await ServerlessFunctionInstanceService.updateOneById({
            id: new ObjectID(existing._id.toString()),
            data: { lastSeenAt: OneUptimeDate.getCurrentDate() },
            props: { isRoot: true },
          });
          return;
        }

        const item: ServerlessFunctionInstance =
          new ServerlessFunctionInstance();
        item.projectId = PROJECT_ID;
        item.serverlessFunctionId = FUNCTION_ID;
        item.instanceName = instanceName;
        item.lastSeenAt = OneUptimeDate.getCurrentDate();
        await ServerlessFunctionInstanceService.create({
          data: item,
          props: { isRoot: true },
        });
      });
      return statements;
    }

    function describeStatements(statements: Array<string>): string {
      const control: number = statements.filter(
        (statement: string): boolean => {
          return TRANSACTION_CONTROL.test(statement);
        },
      ).length;

      return `${statements.length} statements (${control} of them transaction control)`;
    }

    test("what it replaces: the ORM's read and create of a first sighting, and its read and update of a later one", async () => {
      const ormCreate: Array<string> = await recordThroughTheOrm("instance-c");
      const createdByTheOrm: InstanceRow = await only();

      await seenAgo("instance-c", WINDOW_SECONDS + 10);
      const ormUpdate: Array<string> = await recordThroughTheOrm("instance-c");
      const updatedByTheOrm: InstanceRow = await only();

      await database.query(`TRUNCATE "${TABLE}"`);

      const create: Array<string> = await record("instance-c");
      const created: InstanceRow = await only();

      await seenAgo("instance-c", WINDOW_SECONDS + 10);
      const update: Array<string> = await record("instance-c");
      const updated: InstanceRow = await only();

      // eslint-disable-next-line no-console
      console.info(
        `#12387: through the ORM a first sighting took ${describeStatements(
          ormCreate,
        )} and a later one ${describeStatements(
          ormUpdate,
        )}; each takes ${create.length} now`,
      );

      expect(create).toHaveLength(1);
      expect(update).toHaveLength(1);
      expect(ormCreate.length).toBeGreaterThan(create.length);
      expect(ormUpdate.length).toBeGreaterThan(update.length);

      // The rows come out as the ORM made them.
      expect(created.version).toBe(createdByTheOrm.version);
      expect(created.createdByActorType).toBe(
        createdByTheOrm.createdByActorType,
      );
      expect(updated.version).toBe(updatedByTheOrm.version);
      expect(updated.createdByActorType).toBe(
        updatedByTheOrm.createdByActorType,
      );
    });
  },
);
