import CloudResource from "../../../../Models/DatabaseModels/CloudResource";
import Entities from "../../../../Models/DatabaseModels/Index";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import CloudResourceService from "../../../../Server/Services/CloudResourceService";
import CloudResourceReadingsWriter, {
  CLOUD_READINGS_REFRESH_MS,
  CloudReadingsWriteResult,
  CollectedCloudReadings,
} from "../../../../Server/Utils/CloudConnection/CloudResourceReadings";
import logger from "../../../../Server/Utils/Logger";
import {
  CLOUD_READINGS_STALE_MS,
  CloudHealthSeverity,
  CloudResourceReadings,
} from "../../../../Types/Cloud/CloudResourceHealth";
import { CloudResourceKind } from "../../../../Types/Cloud/CloudResourceKind";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import { statementsSentBy } from "../../TestingUtils/Postgres/ClaimRowLocks";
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

/*
 * A RESOURCE'S READINGS, WRITTEN ONLY WHEN WHAT THEY SAY CHANGES, ON
 * POSTGRES (#12356).
 *
 * Every read of a cloud connection - every 5 to 10 minutes - rewrote the
 * readings, their time and the severity of every resource it brought
 * readings for: 144 to 288 new versions a day of each such row of one of
 * the widest tables, with the WAL, the dead tuples and the vacuuming they
 * cost, though a resource's severity rarely moves. Run here through the
 * writer and the resource service's real reads, against a real table, and
 * counted in what Postgres says - the rows each UPDATE returns, and each
 * row's xmin, which every new version of it changes:
 *
 *   - a second read that brings what the rows hold writes none of them:
 *     no readings statement is sent, and no row has a new version;
 *   - a severity change is written on the read that sees it, to that row
 *     alone;
 *   - every row is written again once its readings are
 *     CLOUD_READINGS_REFRESH_MS old;
 *   - a resource whose readings stop is cleared an hour after they were
 *     last written;
 *   - read every five minutes in steady state, a resource gets 3 new
 *     versions an hour, not 12;
 *   - the connection's rows are read without their inventory properties:
 *     only a database's are, for its storage rule.
 *
 * Needs only a bare Postgres: CI's Common test job sets the flag for the
 * one test-setup.sh starts. The CloudResource table is made from the
 * model's column metadata, in a schema of its own (search_path holds only
 * that schema), dropped afterwards. Locally, against a throwaway
 * container:
 *
 *   docker run -d --name cloud-resource-readings-pg -e POSTGRES_PASSWORD=password \
 *     -e POSTGRES_DB=oneuptimedb -p 127.0.0.1:55435:5432 postgres:15
 *   RUN_POSTGRES_CLOUD_RESOURCE_READINGS_TESTS=true \
 *   CLOUD_RESOURCE_READINGS_TEST_DATABASE_HOST=127.0.0.1 \
 *   CLOUD_RESOURCE_READINGS_TEST_DATABASE_PORT=55435 \
 *   DATABASE_PASSWORD=password \
 *     npx jest --runInBand Tests/Server/Utils/CloudConnection/CloudResourceReadingsPostgres.test.ts
 *   docker rm -f cloud-resource-readings-pg
 */

const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_CLOUD_RESOURCE_READINGS_TESTS"] === "true"
    ? describe
    : describe.skip;

const SCHEMA: string = `cloud_resource_readings_${process.pid}_${Date.now()}`;

const T0: Date = new Date("2026-12-03T10:00:00.000Z");
const MINUTE_MS: number = 60 * 1000;
const GIB: number = 1024 * 1024 * 1024;
const PROJECT: ObjectID = ObjectID.generate();
const CONNECTION: ObjectID = ObjectID.generate();
const OTHER_CONNECTION: ObjectID = ObjectID.generate();

const EC2: string = "AWS::EC2::Instance";
const RDS: string = "AWS::RDS::DBInstance";

function minutes(count: number): Date {
  return new Date(T0.getTime() + count * MINUTE_MS);
}

// An instance as each read brings it: its status checks, its CPU and its network.
function instanceReadings(
  at: Date,
  values: { failed?: number; cpu?: number; networkIn?: number } = {},
): CloudResourceReadings {
  const time: string = new Date(at.getTime() - 5 * MINUTE_MS).toISOString();
  return {
    "aws/ec2/statuscheckfailed": { value: values.failed ?? 0, time },
    "aws/ec2/cpuutilization": { value: values.cpu ?? 30, time },
    "aws/ec2/networkin": { value: values.networkIn ?? 1_000_000, time },
  };
}

function databaseReadings(at: Date, freeGib: number): CloudResourceReadings {
  return {
    "aws/rds/freestoragespace": {
      value: freeGib * GIB,
      time: new Date(at.getTime() - 5 * MINUTE_MS).toISOString(),
    },
  };
}

interface Resource {
  id: string;
  identifier: string;
  type: string;
}

describePostgres(
  "a resource's readings, written only when what they say changes, on Postgres",
  () => {
    let database: DataSource;
    let findBy: SpyInstance<typeof CloudResourceService.findBy>;

    async function insert(
      rows: Array<{
        name: string;
        type: string;
        properties?: JSONObject | undefined;
        connection?: ObjectID | undefined;
      }>,
    ): Promise<Array<Resource>> {
      const resources: Array<Resource> = [];

      for (const row of rows) {
        const resource: Resource = {
          id: ObjectID.generate().toString(),
          identifier: `aws:arn:aws:test:us-east-1:123456789012:${row.name}`,
          type: row.type,
        };
        resources.push(resource);

        await database.query(
          `INSERT INTO "CloudResource" ("_id", "projectId", "name", "resourceIdentifier",
            "cloudProvider", "cloudResourceType", "cloudResourceKind", "cloudConnectionId",
            "cloudProperties", "isArchived")
          VALUES ($1, $2, $3, $4, 'aws', $5, $6, $7, $8::jsonb, false)`,
          [
            resource.id,
            PROJECT.toString(),
            row.name,
            resource.identifier,
            row.type,
            CloudResourceKind.Resource,
            (row.connection || CONNECTION).toString(),
            row.properties ? JSON.stringify(row.properties) : null,
          ],
        );
      }

      return resources;
    }

    // Each row's current version: its xmin moves with every new one.
    async function versions(): Promise<Map<string, string>> {
      const rows: Array<{ _id: string; version: string }> =
        await database.query(
          `SELECT "_id", xmin::text AS "version" FROM "CloudResource"`,
        );
      return new Map(
        rows.map((row: { _id: string; version: string }): [string, string] => {
          return [row._id, row.version];
        }),
      );
    }

    function changed(
      before: Map<string, string>,
      after: Map<string, string>,
    ): Array<string> {
      return Array.from(after.keys()).filter((id: string): boolean => {
        return before.get(id) !== after.get(id);
      });
    }

    async function stored(resource: Resource): Promise<{
      readingsAt: Date | null;
      severity: string | null;
      readings: JSONObject | null;
    }> {
      const rows: Array<{
        cloudReadingsAt: Date | null;
        healthSeverity: string | null;
        cloudReadings: JSONObject | null;
      }> = await database.query(
        `SELECT "cloudReadingsAt", "healthSeverity", "cloudReadings" FROM "CloudResource" WHERE "_id" = $1`,
        [resource.id],
      );
      return {
        readingsAt: rows[0]!.cloudReadingsAt,
        severity: rows[0]!.healthSeverity,
        readings: rows[0]!.cloudReadings,
      };
    }

    async function read(
      at: Date,
      brought: Array<[Resource, CloudResourceReadings]>,
    ): Promise<{
      result: CloudReadingsWriteResult;
      statements: Array<string>;
    }> {
      return await statementsSentBy((): Promise<CloudReadingsWriteResult> => {
        return CloudResourceReadingsWriter.write({
          projectId: PROJECT,
          connectionId: CONNECTION,
          writtenAt: at,
          collected: new Map<string, CollectedCloudReadings>(
            brought.map(
              ([resource, readings]: [Resource, CloudResourceReadings]): [
                string,
                CollectedCloudReadings,
              ] => {
                return [
                  resource.identifier.toLowerCase(),
                  { provider: "aws", resourceType: resource.type, readings },
                ];
              },
            ),
          ),
        });
      });
    }

    function readingsWrites(statements: Array<string>): Array<string> {
      return statements.filter((statement: string): boolean => {
        return statement.includes(`SET "cloudReadings"`);
      });
    }

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["CLOUD_RESOURCE_READINGS_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["CLOUD_RESOURCE_READINGS_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["CLOUD_RESOURCE_READINGS_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema: SCHEMA,
        synchronize: false,
        extra: { options: `-c search_path=${SCHEMA}`, max: 4 },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${SCHEMA}"`);

      // The model's own columns, typed as TypeORM types them, without the foreign keys.
      const metadata: EntityMetadata = database.getMetadata(CloudResource);
      const columns: Map<string, string> = new Map<string, string>();

      for (const column of metadata.columns as Array<ColumnMetadata>) {
        if (columns.has(column.databaseName)) {
          continue;
        }

        let definition: string = database.driver.normalizeType(column);

        if (column.isArray) {
          definition += "[]";
        }

        if (column.isPrimary) {
          definition += " PRIMARY KEY";
        } else if (column.isCreateDate || column.isUpdateDate) {
          definition += " NOT NULL DEFAULT now()";
        } else if (column.isVersion) {
          definition += " NOT NULL DEFAULT 1";
        }

        columns.set(column.databaseName, definition);
      }

      await database.query(
        `CREATE TABLE "CloudResource" (${Array.from(columns.entries())
          .map(([name, definition]: [string, string]): string => {
            return `"${name}" ${definition}`;
          })
          .join(", ")})`,
      );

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
      await database.query(`TRUNCATE "CloudResource"`);

      for (const level of ["debug", "info", "warn", "error"] as const) {
        jest.spyOn(logger, level).mockImplementation((() => {
          return undefined;
        }) as never);
      }

      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database);
      // Through to the service's real reads: only watched.
      findBy = jest.spyOn(CloudResourceService, "findBy");
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    test("a second read that brings what the rows hold writes none of them: no readings statement, no new row version", async () => {
      const resources: Array<Resource> = await insert([
        { name: "web-1", type: EC2 },
        { name: "web-2", type: EC2 },
        { name: "web-3", type: EC2 },
        { name: "orders", type: RDS, properties: { AllocatedStorage: 100 } },
      ]);
      // Another connection's row of the same account: never this read's.
      await insert([
        { name: "elsewhere", type: EC2, connection: OTHER_CONNECTION },
      ]);
      const bring: (
        at: Date,
        cpu: number,
      ) => Array<[Resource, CloudResourceReadings]> = (
        at: Date,
        cpu: number,
      ): Array<[Resource, CloudResourceReadings]> => {
        return resources.map(
          (resource: Resource): [Resource, CloudResourceReadings] => {
            return [
              resource,
              resource.type === RDS
                ? databaseReadings(at, 40)
                : instanceReadings(at, { cpu }),
            ];
          },
        );
      };

      const first: { result: CloudReadingsWriteResult } = await read(
        minutes(0),
        bring(minutes(0), 30),
      );
      const afterFirst: Map<string, string> = await versions();
      const second: {
        result: CloudReadingsWriteResult;
        statements: Array<string>;
      } = await read(minutes(5), bring(minutes(5), 32));
      const afterSecond: Map<string, string> = await versions();

      expect(first.result).toEqual({
        written: 4,
        unchanged: 0,
        needingAttention: 0,
        cleared: 0,
      });
      expect(second.result).toEqual({
        written: 0,
        unchanged: 4,
        needingAttention: 0,
        cleared: 0,
      });
      expect(readingsWrites(second.statements)).toEqual([]);
      expect(changed(afterFirst, afterSecond)).toEqual([]);
      // What the first read wrote stands, with its time.
      expect((await stored(resources[0]!)).readingsAt).toEqual(minutes(0));
    });

    test("a severity change is written on the read that sees it, to that row alone", async () => {
      const [failing, steady] = await insert([
        { name: "web-1", type: EC2 },
        { name: "web-2", type: EC2 },
      ]);

      await read(minutes(0), [
        [failing!, instanceReadings(minutes(0))],
        [steady!, instanceReadings(minutes(0))],
      ]);
      const before: Map<string, string> = await versions();
      const seen: { result: CloudReadingsWriteResult } = await read(
        minutes(5),
        [
          [failing!, instanceReadings(minutes(5), { failed: 1 })],
          [steady!, instanceReadings(minutes(5))],
        ],
      );

      expect(seen.result.written).toBe(1);
      expect(seen.result.unchanged).toBe(1);
      expect(changed(before, await versions())).toEqual([failing!.id]);
      expect(await stored(failing!)).toMatchObject({
        readingsAt: minutes(5),
        severity: CloudHealthSeverity.Critical,
      });
    });

    test(`every row is written again once its readings are ${CLOUD_READINGS_REFRESH_MS / MINUTE_MS} minutes old`, async () => {
      const resources: Array<Resource> = await insert([
        { name: "web-1", type: EC2 },
        { name: "web-2", type: EC2 },
      ]);
      const bring: (at: Date) => Array<[Resource, CloudResourceReadings]> = (
        at: Date,
      ): Array<[Resource, CloudResourceReadings]> => {
        return resources.map(
          (resource: Resource): [Resource, CloudResourceReadings] => {
            return [resource, instanceReadings(at)];
          },
        );
      };

      await read(minutes(0), bring(minutes(0)));
      const quiet: { result: CloudReadingsWriteResult } = await read(
        minutes(15),
        bring(minutes(15)),
      );
      const before: Map<string, string> = await versions();
      const refreshed: { result: CloudReadingsWriteResult } = await read(
        minutes(20),
        bring(minutes(20)),
      );

      expect(quiet.result.written).toBe(0);
      expect(refreshed.result.written).toBe(2);
      expect(changed(before, await versions()).sort()).toEqual(
        resources
          .map((resource: Resource): string => {
            return resource.id;
          })
          .sort(),
      );
      expect((await stored(resources[1]!)).readingsAt).toEqual(minutes(20));
    });

    test("a resource whose readings stop is cleared an hour after they were last written", async () => {
      const [failing, other] = await insert([
        { name: "web-1", type: EC2 },
        { name: "web-2", type: EC2 },
      ]);

      await read(minutes(0), [
        [failing!, instanceReadings(minutes(0), { failed: 1 })],
        [other!, instanceReadings(minutes(0))],
      ]);

      // It is read no more; the other one still is.
      const at60: { result: CloudReadingsWriteResult } = await read(
        new Date(T0.getTime() + CLOUD_READINGS_STALE_MS),
        [[other!, instanceReadings(minutes(60))]],
      );
      expect(at60.result.cleared).toBe(0);
      expect((await stored(failing!)).severity).toBe(
        CloudHealthSeverity.Critical,
      );

      const at65: { result: CloudReadingsWriteResult } = await read(
        minutes(65),
        [[other!, instanceReadings(minutes(65))]],
      );
      expect(at65.result.cleared).toBe(1);
      expect((await stored(failing!)).severity).toBeNull();
    });

    test("read every five minutes in steady state, a resource gets 3 new row versions an hour, not 12", async () => {
      const resources: Array<Resource> = await insert(
        [1, 2, 3, 4, 5].map((index: number) => {
          return { name: `web-${index}`, type: EC2 };
        }),
      );
      // A CPU within a few points, a network a third either way.
      const noise: Array<number> = [0, 0.3, -0.25, 0.1, -0.3, 0.2, -0.1];
      const versionsPerRow: Map<string, number> = new Map<string, number>();
      let previous: Map<string, string> = await versions();

      for (let step: number = 0; step < 24; step++) {
        const at: Date = minutes(step * 5);
        await read(
          at,
          resources.map(
            (
              resource: Resource,
              index: number,
            ): [Resource, CloudResourceReadings] => {
              const jitter: number = noise[(step + index) % noise.length]!;
              return [
                resource,
                instanceReadings(at, {
                  cpu: 30 + jitter * 10,
                  networkIn: 1_000_000 * (1 + jitter),
                }),
              ];
            },
          ),
        );
        const current: Map<string, string> = await versions();

        // The second hour's reads only.
        if (step >= 12) {
          for (const id of changed(previous, current)) {
            versionsPerRow.set(id, (versionsPerRow.get(id) || 0) + 1);
          }
        }
        previous = current;
      }

      expect(
        resources.map((resource: Resource): number => {
          return versionsPerRow.get(resource.id) || 0;
        }),
      ).toEqual([3, 3, 3, 3, 3]);

      // And never stale: written within a refresh of the last read.
      for (const resource of resources) {
        expect(
          minutes(115).getTime() -
            new Date((await stored(resource)).readingsAt!).getTime(),
        ).toBeLessThan(CLOUD_READINGS_REFRESH_MS);
      }
    });

    test("the connection's rows are read without their inventory properties: only a database's are, for its storage rule", async () => {
      const [orders, instance] = await insert([
        { name: "orders", type: RDS, properties: { AllocatedStorage: 100 } },
        {
          name: "web-1",
          type: EC2,
          properties: { InstanceType: "m5.large", Tags: { team: "web" } },
        },
      ]);

      const { result, statements } = await read(minutes(0), [
        [orders!, databaseReadings(minutes(0), 4)],
        [instance!, instanceReadings(minutes(0))],
      ]);

      const selects: Array<string> = statements.filter(
        (statement: string): boolean => {
          return statement.trimStart().slice(0, 6).toUpperCase() === "SELECT";
        },
      );
      // One read of the connection's rows, and one of the database's properties.
      expect(selects).toHaveLength(2);
      expect(selects[0]).not.toContain("cloudProperties");
      expect(selects[1]).toContain("cloudProperties");
      expect(findBy).toHaveBeenCalledTimes(2);

      const asked: {
        objectLiteralParameters?: Record<string, unknown>;
        _objectLiteralParameters?: Record<string, unknown>;
      } = (findBy.mock.calls[1]![0] as unknown as { query: { _id: never } })
        .query._id;
      expect(
        Object.values(
          asked.objectLiteralParameters || asked._objectLiteralParameters || {},
        )[0],
      ).toEqual([orders!.id]);

      // Judged with its allocation: 96% full.
      expect(result.needingAttention).toBe(1);
      expect((await stored(orders!)).severity).toBe(
        CloudHealthSeverity.Critical,
      );
    });
  },
);
