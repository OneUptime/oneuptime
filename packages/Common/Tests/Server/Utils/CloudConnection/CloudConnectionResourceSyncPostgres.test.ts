import CloudResource from "../../../../Models/DatabaseModels/CloudResource";
import Entities from "../../../../Models/DatabaseModels/Index";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import CloudResourceLabelRuleEngineService from "../../../../Server/Services/CloudResourceLabelRuleEngineService";
import CloudResourceOwnerRuleEngineService from "../../../../Server/Services/CloudResourceOwnerRuleEngineService";
import CloudResourceService, {
  CloudMonitoredResourceFindOrCreateResult,
} from "../../../../Server/Services/CloudResourceService";
import CloudConnectionResourceSync, {
  CloudConnectionSyncResult,
  MAX_NEW_RESOURCES_PER_READ,
  getInventoryFingerprint,
} from "../../../../Server/Utils/CloudConnection/CloudConnectionResourceSync";
import {
  CloudDiscoveredResource,
  CloudInventoryItem,
} from "../../../../Server/Utils/CloudConnection/CloudConnectorTypes";
import logger from "../../../../Server/Utils/Logger";
import { HEARTBEAT_ROW_PRESENT } from "../../../../Server/Utils/Telemetry/ResourceHeartbeat";
import { CloudRelationshipKind } from "../../../../Types/Cloud/CloudInventory";
import { CloudProvider } from "../../../../Types/Cloud/CloudPlatform";
import {
  CloudMonitoredResource,
  CloudMonitoringSource,
  buildCloudMonitoredResourceIdentifier,
} from "../../../../Types/Cloud/CloudMonitoredResource";
import { CloudResourceKind } from "../../../../Types/Cloud/CloudResourceKind";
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
 * THE RESOURCES A CONNECTION HOLDS, KEPT IN STEP WITH ITS READS, ON
 * POSTGRES (#12341).
 *
 * A read and an inventory listing add what they found that the connection
 * does not hold, MAX_NEW_RESOURCES_PER_READ at a time, and say when there
 * is more - the next read then comes within a minute. Until #12341 every
 * resource the connection did not hold counted as one to add, whether or
 * not it could be added: a connection over an account another connection
 * reads, a project at its resource budget, or a connection holding more
 * than the 10,000 rows a read loaded (the newest, archived ones among
 * them) had more than 500 "to add" for good, and was read - its whole
 * inventory listed - back to back, every minute, for ever. Run against a
 * real Postgres, through the sync and the resource service's reads and
 * writes (only find-or-create, the sighting and the listing write are
 * stand-ins, counted):
 *
 *   - a connection holding 12,000 rows, 2,000 of them archived last, reads
 *     all 10,000 live ones, a page at a time: a read that finds them all
 *     adds none, and has nothing more to add;
 *   - a second connection over the same account finds, creates, links and
 *     writes none of the first one's 600 rows, read or listed;
 *   - rows no connection holds (ingest's) are linked as they are, before
 *     any create, at the budget too: a budget's refusal stops the read
 *     there, and it has nothing more to add;
 *   - a row the connection archived, found again, is held: never created,
 *     and a listing that says the same only marks it listed - its last
 *     seen moves past its archiving, and the sweep brings it back;
 *   - 1,200 new resources are added in three reads, 500 at a time;
 *   - what a connection holds is counted by the database, in one
 *     statement (#12360): its live rows of the project, a row per type and
 *     Region - not an archived, deleted, environment, other project's or
 *     other connection's row - and a read's rows come without their tags.
 *
 * Needs only a bare Postgres: CI's Common test job sets the flag for the
 * one test-setup.sh starts. The CloudResource table is made from the
 * model's column metadata, with its unique (projectId, resourceIdentifier)
 * index, in a schema of its own (search_path holds only that schema),
 * dropped afterwards. Locally, against a throwaway container:
 *
 *   docker run -d --name cloud-resource-sync-pg -e POSTGRES_PASSWORD=password \
 *     -e POSTGRES_DB=oneuptimedb -p 127.0.0.1:55434:5432 postgres:15
 *   RUN_POSTGRES_CLOUD_RESOURCE_SYNC_TESTS=true \
 *   CLOUD_RESOURCE_SYNC_TEST_DATABASE_HOST=127.0.0.1 \
 *   CLOUD_RESOURCE_SYNC_TEST_DATABASE_PORT=55434 \
 *   DATABASE_PASSWORD=password \
 *     npx jest --runInBand Tests/Server/Utils/CloudConnection/CloudConnectionResourceSyncPostgres.test.ts
 *   docker rm -f cloud-resource-sync-pg
 */

const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_CLOUD_RESOURCE_SYNC_TESTS"] === "true"
    ? describe
    : describe.skip;

const SCHEMA: string = `cloud_resource_sync_${process.pid}_${Date.now()}`;

const NOW: Date = new Date("2026-12-03T10:00:00.000Z");
const DAY: number = 24 * 60 * 60 * 1000;
const PROJECT: ObjectID = ObjectID.generate();
const CONNECTION: ObjectID = ObjectID.generate();
const OTHER_CONNECTION: ObjectID = ObjectID.generate();
const ACCOUNT: string = "123456789012";

// A statement that writes rows.
const WRITE: RegExp = /^\s*(UPDATE|INSERT|DELETE)\b/i;

function queue(name: string): CloudMonitoredResource {
  const arn: string = `arn:aws:sqs:us-east-1:${ACCOUNT}:${name}`;

  return {
    provider: CloudProvider.AWS,
    source: CloudMonitoringSource.AwsCloudWatch,
    resourceType: "AWS::SQS::Queue",
    name,
    providerResourceId: arn,
    accountId: ACCOUNT,
    region: "us-east-1",
    resourceGroup: "",
    identityKey: arn,
    telemetryAttributes: { QueueName: name },
  };
}

function queues(prefix: string, count: number): Array<CloudMonitoredResource> {
  return Array.from(
    { length: count },
    (_value: unknown, index: number): CloudMonitoredResource => {
      return queue(`${prefix}-${index}`);
    },
  );
}

function itemOf(resource: CloudMonitoredResource): CloudInventoryItem {
  return {
    resource,
    tags: { team: "payments" },
    properties: { VisibilityTimeout: 30 },
    relationships: [{ kind: CloudRelationshipKind.RunsIn, target: ACCOUNT }],
    endpoints: [],
  };
}

function found(resource: CloudMonitoredResource): CloudDiscoveredResource {
  return { resource };
}

// A CloudResource row: what the sync reads and writes of it, the rest null.
interface ResourceRow {
  resource: CloudMonitoredResource;
  holder: ObjectID | null;
  isArchived?: boolean | undefined;
  createdAt?: Date | undefined;
  lastSeenAt?: Date | undefined;
  autoArchivedAt?: Date | undefined;
  fingerprint?: string | undefined;
  projectId?: ObjectID | undefined;
  kind?: CloudResourceKind | undefined;
  deletedAt?: Date | undefined;
  tags?: Record<string, string> | undefined;
}

describePostgres(
  "a connection's resources, kept in step with its reads, on Postgres",
  () => {
    let database: DataSource;
    let findOrCreate: SpyInstance<
      typeof CloudResourceService.findOrCreateMonitoredResource
    >;
    let sighting: SpyInstance<
      typeof CloudResourceService.recordMonitoredResourceSighting
    >;
    let listing: SpyInstance<
      typeof CloudResourceService.recordInventoryListing
    >;
    // How many more rows find-or-create may make: the project's budget.
    let budgetLeft: number;

    // Inserts the rows, 500 to a statement. Answers their ids, in order.
    async function insert(rows: Array<ResourceRow>): Promise<Array<string>> {
      const columns: Array<string> = [
        "_id",
        "projectId",
        "name",
        "resourceIdentifier",
        "providerResourceId",
        "cloudResourceType",
        "cloudResourceKind",
        "cloudRegion",
        "cloudAccountId",
        "cloudResourceGroup",
        "cloudConnectionId",
        "isArchived",
        "createdAt",
        "lastSeenAt",
        "archivedAt",
        "autoArchivedAt",
        "cloudInventoryFingerprint",
        "deletedAt",
        "cloudTags",
      ];
      const ids: Array<string> = [];

      for (let at: number = 0; at < rows.length; at += 500) {
        const values: Array<unknown> = [];
        const tuples: Array<string> = rows
          .slice(at, at + 500)
          .map((row: ResourceRow): string => {
            const id: string = ObjectID.generate().toString();
            ids.push(id);

            const cells: Array<unknown> = [
              id,
              (row.projectId || PROJECT).toString(),
              row.resource.name,
              buildCloudMonitoredResourceIdentifier(row.resource),
              row.resource.providerResourceId,
              row.resource.resourceType,
              row.kind || CloudResourceKind.Resource,
              row.resource.region,
              row.resource.accountId,
              row.resource.resourceGroup,
              row.holder ? row.holder.toString() : null,
              Boolean(row.isArchived),
              (
                row.createdAt || new Date(NOW.getTime() - 30 * DAY)
              ).toISOString(),
              row.lastSeenAt ? row.lastSeenAt.toISOString() : null,
              row.autoArchivedAt ? row.autoArchivedAt.toISOString() : null,
              row.autoArchivedAt ? row.autoArchivedAt.toISOString() : null,
              row.fingerprint ?? null,
              row.deletedAt ? row.deletedAt.toISOString() : null,
              row.tags ? JSON.stringify(row.tags) : null,
            ];

            return `(${cells
              .map((cell: unknown): string => {
                values.push(cell);
                return `$${values.length}`;
              })
              .join(", ")})`;
          });

        await database.query(
          `INSERT INTO "CloudResource" (${columns
            .map((column: string): string => {
              return `"${column}"`;
            })
            .join(", ")}) VALUES ${tuples.join(", ")}`,
          values,
        );
      }

      return ids;
    }

    async function heldBy(connection: ObjectID): Promise<number> {
      const rows: Array<{ count: number }> = await database.query(
        `SELECT COUNT(*)::int AS "count" FROM "CloudResource" WHERE "cloudConnectionId" = $1`,
        [connection.toString()],
      );

      return rows[0]!.count;
    }

    function writes(statements: Array<string>): Array<string> {
      return statements.filter((statement: string): boolean => {
        return WRITE.test(statement);
      });
    }

    async function read(
      connection: ObjectID,
      discovered: Array<CloudMonitoredResource>,
    ): Promise<{
      result: CloudConnectionSyncResult;
      statements: Array<string>;
    }> {
      // As the pull runner reads them: without the tags an inventory compares.
      const linked: Awaited<
        ReturnType<typeof CloudConnectionResourceSync.loadHeld>
      > = await CloudConnectionResourceSync.loadHeld({
        projectId: PROJECT,
        connectionId: connection,
      });

      return await statementsSentBy((): Promise<CloudConnectionSyncResult> => {
        return CloudConnectionResourceSync.sync({
          projectId: PROJECT,
          connectionId: connection,
          linked,
          discovered: discovered.map(found),
          completelyListedAccounts: [ACCOUNT],
        });
      });
    }

    async function list(
      connection: ObjectID,
      listed: Array<CloudMonitoredResource>,
    ): Promise<{
      result: CloudConnectionSyncResult;
      statements: Array<string>;
    }> {
      return await statementsSentBy((): Promise<CloudConnectionSyncResult> => {
        return CloudConnectionResourceSync.syncInventory({
          projectId: PROJECT,
          connectionId: connection,
          items: listed.map(itemOf),
          completelyListed: [],
          listedAt: NOW,
        });
      });
    }

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["CLOUD_RESOURCE_SYNC_TEST_DATABASE_HOST"] || "localhost",
        port: Number(
          process.env["CLOUD_RESOURCE_SYNC_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["CLOUD_RESOURCE_SYNC_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema: SCHEMA,
        synchronize: false,
        extra: { options: `-c search_path=${SCHEMA}`, max: 4 },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${SCHEMA}"`);

      /*
       * The model's own columns, typed as TypeORM types them, without the
       * foreign keys - and the unique index a lookup by identifier uses.
       */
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
      await database.query(
        `CREATE UNIQUE INDEX ON "CloudResource" ("projectId", "resourceIdentifier")`,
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
      budgetLeft = 100_000;

      for (const level of ["debug", "info", "warn", "error"] as const) {
        jest.spyOn(logger, level).mockImplementation((() => {
          return undefined;
        }) as never);
      }

      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database);

      /*
       * Find-or-create as the service does it - the row by its identifier,
       * else, under the budget, a new one no connection holds - without the
       * create's hooks.
       */
      findOrCreate = jest
        .spyOn(CloudResourceService, "findOrCreateMonitoredResource")
        .mockImplementation(
          async (data: {
            resource: CloudMonitoredResource;
          }): Promise<CloudMonitoredResourceFindOrCreateResult> => {
            const existing: Array<{ _id: string }> = await database.query(
              `SELECT "_id" FROM "CloudResource"
              WHERE "projectId" = $1 AND LOWER("resourceIdentifier") = LOWER($2)
                AND "deletedAt" IS NULL`,
              [
                PROJECT.toString(),
                buildCloudMonitoredResourceIdentifier(data.resource),
              ],
            );
            const model: CloudResource = new CloudResource();

            if (existing[0]) {
              model.id = new ObjectID(existing[0]._id);
              return { cloudResource: model, created: false };
            }

            if (budgetLeft <= 0) {
              return {
                cloudResource: null,
                created: false,
                isOverBudget: true,
              };
            }

            budgetLeft--;
            model.id = new ObjectID(
              (await insert([{ resource: data.resource, holder: null }]))[0]!,
            );
            return { cloudResource: model, created: true };
          },
        );
      sighting = jest
        .spyOn(CloudResourceService, "recordMonitoredResourceSighting")
        .mockResolvedValue(HEARTBEAT_ROW_PRESENT);
      listing = jest
        .spyOn(CloudResourceService, "recordInventoryListing")
        .mockResolvedValue(undefined);
      jest
        .spyOn(CloudResourceLabelRuleEngineService, "applyRulesToCloudResource")
        .mockResolvedValue(undefined as never);
      jest
        .spyOn(CloudResourceOwnerRuleEngineService, "applyRulesToCloudResource")
        .mockResolvedValue(undefined as never);
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    test("a connection holding 12,000 rows, 2,000 archived last, reads all 10,000 live ones: a read that finds them all adds none", async () => {
      const live: Array<CloudMonitoredResource> = queues("live", 10000);
      await insert(
        live.map((resource: CloudMonitoredResource): ResourceRow => {
          return {
            resource,
            holder: CONNECTION,
            createdAt: new Date(NOW.getTime() - 20 * DAY),
          };
        }),
      );
      await insert(
        queues("gone", 2000).map(
          (resource: CloudMonitoredResource): ResourceRow => {
            return {
              resource,
              holder: CONNECTION,
              isArchived: true,
              createdAt: new Date(NOW.getTime() - 2 * DAY),
              autoArchivedAt: new Date(NOW.getTime() - DAY),
            };
          },
        ),
      );

      // What a read loaded until #12341: the 10,000 created last, 8,000 live.
      const newest: Array<{ live: number }> = await database.query(
        `SELECT COUNT(*) FILTER (WHERE NOT "isArchived")::int AS "live"
        FROM (SELECT "isArchived" FROM "CloudResource"
          WHERE "cloudConnectionId" = $1 ORDER BY "createdAt" DESC LIMIT 10000) AS "newest"`,
        [CONNECTION.toString()],
      );
      expect(newest[0]!.live).toBe(8000);

      const loaded: {
        result: Awaited<
          ReturnType<typeof CloudConnectionResourceSync.loadHeld>
        >;
        statements: Array<string>;
      } = await statementsSentBy(
        (): ReturnType<typeof CloudConnectionResourceSync.loadHeld> => {
          return CloudConnectionResourceSync.loadHeld({
            projectId: PROJECT,
            connectionId: CONNECTION,
          });
        },
      );

      expect(loaded.result).toHaveLength(10000);
      expect(
        loaded.result.every((row: { isArchived: boolean }): boolean => {
          return !row.isArchived;
        }),
      ).toBe(true);
      // Five pages of 2,000, and the one that found none left.
      expect(loaded.statements).toHaveLength(6);

      const run: {
        result: CloudConnectionSyncResult;
        statements: Array<string>;
      } = await statementsSentBy((): Promise<CloudConnectionSyncResult> => {
        return CloudConnectionResourceSync.sync({
          projectId: PROJECT,
          connectionId: CONNECTION,
          linked: loaded.result,
          discovered: live.map(found),
          completelyListedAccounts: [],
        });
      });

      expect(findOrCreate).not.toHaveBeenCalled();
      // Nothing looked up, linked or archived: the count only, in one statement (#12360).
      expect(run.statements).toHaveLength(1);
      expect(run.statements[0]).toContain("GROUP BY");
      expect(writes(run.statements)).toEqual([]);
      expect(run.result.newResources).toBe(0);
      expect(run.result.resourceCount).toBe(10000);
      expect(run.result.hasMore).toBe(false);
    }, 120_000);

    test("a second connection over the same account finds, creates, links and writes none of the first one's rows, read or listed", async () => {
      const theirs: Array<CloudMonitoredResource> = queues("theirs", 600);
      await insert(
        theirs.map((resource: CloudMonitoredResource): ResourceRow => {
          return {
            resource,
            holder: CONNECTION,
            fingerprint: getInventoryFingerprint(itemOf(resource)),
          };
        }),
      );

      const readByOther: {
        result: CloudConnectionSyncResult;
        statements: Array<string>;
      } = await read(OTHER_CONNECTION, theirs);

      expect(findOrCreate).not.toHaveBeenCalled();
      expect(sighting).not.toHaveBeenCalled();
      expect(writes(readByOther.statements)).toEqual([]);
      expect(readByOther.result.newResources).toBe(0);
      expect(readByOther.result.hasMore).toBe(false);

      const listedByOther: {
        result: CloudConnectionSyncResult;
        statements: Array<string>;
      } = await list(OTHER_CONNECTION, theirs);

      expect(findOrCreate).not.toHaveBeenCalled();
      expect(listing).not.toHaveBeenCalled();
      expect(writes(listedByOther.statements)).toEqual([]);
      expect(listedByOther.result.hasMore).toBe(false);

      // Still the first one's, every one.
      expect(await heldBy(CONNECTION)).toBe(600);
      expect(await heldBy(OTHER_CONNECTION)).toBe(0);
    }, 120_000);

    test("rows no connection holds are linked as they are, before any create, at the budget too: its refusal stops the read, which has nothing more to add", async () => {
      const ingests: Array<CloudMonitoredResource> = queues("ingest", 3);
      await insert(
        ingests.map((resource: CloudMonitoredResource): ResourceRow => {
          return { resource, holder: null };
        }),
      );
      budgetLeft = 0;

      const run: {
        result: CloudConnectionSyncResult;
        statements: Array<string>;
      } = await read(CONNECTION, [...queues("new", 700), ...ingests]);

      // One refusal, not 500.
      expect(findOrCreate).toHaveBeenCalledTimes(1);
      expect(await heldBy(CONNECTION)).toBe(3);
      expect(run.result.newResources).toBe(3);
      expect(run.result.resourceCount).toBe(3);
      expect(run.result.budgetReached).toBe(true);
      expect(run.result.hasMore).toBe(false);
      // Nothing was created.
      expect(
        (
          await database.query(
            `SELECT COUNT(*)::int AS "count" FROM "CloudResource"`,
          )
        )[0].count,
      ).toBe(3);
    }, 120_000);

    test("a row the connection archived, found again, is held: never created, a listing that says the same only marks it listed, and the sweep brings it back", async () => {
      const back: CloudMonitoredResource = queue("back");
      const inserted: Array<string> = await insert([
        {
          resource: back,
          holder: CONNECTION,
          isArchived: true,
          lastSeenAt: new Date(NOW.getTime() - 8 * DAY),
          autoArchivedAt: new Date(NOW.getTime() - DAY),
          fingerprint: getInventoryFingerprint(itemOf(back)),
        },
      ]);
      const id: string = inserted[0]!;

      const listed: {
        result: CloudConnectionSyncResult;
        statements: Array<string>;
      } = await list(CONNECTION, [back]);

      expect(findOrCreate).not.toHaveBeenCalled();
      expect(listing).not.toHaveBeenCalled();
      // Its one write: marked listed, with whatever else said the same.
      expect(writes(listed.statements)).toHaveLength(1);
      expect(listed.result.newResources).toBe(0);
      expect(listed.result.hasMore).toBe(false);

      const marked: Array<{ lastSeenAt: Date; inventoriedAt: Date }> =
        await database.query(
          `SELECT "lastSeenAt", "inventoriedAt" FROM "CloudResource" WHERE "_id" = $1`,
          [id],
        );
      expect(marked[0]!.lastSeenAt).toEqual(NOW);
      expect(marked[0]!.inventoriedAt).toEqual(NOW);

      // A read of its account in full sees it: no create, a sighting.
      await read(CONNECTION, [back]);
      expect(findOrCreate).not.toHaveBeenCalled();
      expect(sighting).toHaveBeenCalledTimes(1);
      expect(sighting.mock.calls[0]![0].cloudResourceId.toString()).toBe(id);

      // Seen since it was archived: the sweep brings it back.
      expect(
        await CloudResourceService.restoreReportingMonitoredResources(),
      ).toBe(1);
      expect(
        (
          await database.query(
            `SELECT "isArchived" FROM "CloudResource" WHERE "_id" = $1`,
            [id],
          )
        )[0].isArchived,
      ).toBe(false);
    }, 120_000);

    test(`1,200 new resources are added in three reads, ${MAX_NEW_RESOURCES_PER_READ} at a time: more to add until the last`, async () => {
      const all: Array<CloudMonitoredResource> = queues("new", 1200);
      const reads: Array<CloudConnectionSyncResult> = [];

      for (let index: number = 0; index < 3; index++) {
        reads.push((await read(CONNECTION, all)).result);
      }

      expect(
        reads.map(
          (result: CloudConnectionSyncResult): Array<number | boolean> => {
            return [result.newResources, result.hasMore, result.resourceCount];
          },
        ),
      ).toEqual([
        [500, true, 500],
        [500, true, 1000],
        [200, false, 1200],
      ]);
      expect(findOrCreate).toHaveBeenCalledTimes(1200);

      // A fourth finds nothing to add, and looks nothing up.
      const fourth: {
        result: CloudConnectionSyncResult;
        statements: Array<string>;
      } = await read(CONNECTION, all);
      expect(findOrCreate).toHaveBeenCalledTimes(1200);
      expect(fourth.result.newResources).toBe(0);
      expect(fourth.result.hasMore).toBe(false);
    }, 120_000);

    test("what a connection holds is counted by the database in one statement: its live rows of the project, by type and Region, and nothing else (#12360)", async () => {
      const otherProject: ObjectID = ObjectID.generate();
      const inEu: (
        resource: CloudMonitoredResource,
      ) => CloudMonitoredResource = (
        resource: CloudMonitoredResource,
      ): CloudMonitoredResource => {
        return { ...resource, region: "eu-west-1" };
      };
      const bucket: (name: string) => CloudMonitoredResource = (
        name: string,
      ): CloudMonitoredResource => {
        return {
          ...queue(name),
          resourceType: "AWS::S3::Bucket",
          providerResourceId: `arn:aws:s3:::${name}`,
          identityKey: `arn:aws:s3:::${name}`,
          region: "",
        };
      };

      await insert([
        // Counted: 3 queues in us-east-1, 2 in eu-west-1, a bucket without a Region.
        ...queues("east", 3).map((resource: CloudMonitoredResource) => {
          return { resource, holder: CONNECTION, tags: { team: "web" } };
        }),
        ...queues("west", 2).map((resource: CloudMonitoredResource) => {
          return { resource: inEu(resource), holder: CONNECTION };
        }),
        { resource: bucket("logs"), holder: CONNECTION },
        // Not counted: archived, deleted, an environment, another connection's, another project's.
        { resource: queue("archived"), holder: CONNECTION, isArchived: true },
        {
          resource: queue("deleted"),
          holder: CONNECTION,
          deletedAt: new Date(NOW.getTime() - DAY),
        },
        {
          resource: queue("environment"),
          holder: CONNECTION,
          kind: CloudResourceKind.Environment,
        },
        { resource: queue("theirs"), holder: OTHER_CONNECTION },
        {
          resource: queue("elsewhere"),
          holder: CONNECTION,
          projectId: otherProject,
        },
        { resource: queue("unheld"), holder: null },
      ]);

      const linked: Awaited<
        ReturnType<typeof CloudConnectionResourceSync.loadHeld>
      > = await CloudConnectionResourceSync.loadHeld({
        projectId: PROJECT,
        connectionId: CONNECTION,
      });
      const run: {
        result: CloudConnectionSyncResult;
        statements: Array<string>;
      } = await statementsSentBy((): Promise<CloudConnectionSyncResult> => {
        return CloudConnectionResourceSync.sync({
          projectId: PROJECT,
          connectionId: CONNECTION,
          linked,
          discovered: [],
          // No account listed whole, so nothing is swept: the read only counts.
          completelyListedAccounts: [],
        });
      });

      // The count is the read's one statement: no row read back.
      expect(run.statements).toHaveLength(1);
      expect(run.statements[0]).toContain("GROUP BY");
      expect(run.result.resourceCount).toBe(6);
      expect(run.result.resourceTypes).toEqual([
        { type: "AWS::SQS::Queue", count: 5 },
        { type: "AWS::S3::Bucket", count: 1 },
      ]);
      expect(run.result.regions).toEqual([
        { region: "us-east-1", count: 3 },
        { region: "eu-west-1", count: 2 },
      ]);

      // As the inventory counts it too.
      const listed: {
        result: CloudConnectionSyncResult;
        statements: Array<string>;
      } = await list(CONNECTION, []);

      expect(listed.result.resourceCount).toBe(6);
      expect(listed.result.resourceTypes).toEqual(run.result.resourceTypes);
      expect(listed.result.regions).toEqual(run.result.regions);
    }, 120_000);

    test("a read loads what it compares, not the tags or the listing's hash; an inventory loads both", async () => {
      await insert(
        queues("tagged", 3).map((resource: CloudMonitoredResource) => {
          return {
            resource,
            holder: CONNECTION,
            tags: { team: "web", "cost-center": "1234" },
            fingerprint: getInventoryFingerprint(itemOf(resource)),
          };
        }),
      );

      const held: {
        result: Awaited<
          ReturnType<typeof CloudConnectionResourceSync.loadHeld>
        >;
        statements: Array<string>;
      } = await statementsSentBy(
        (): ReturnType<typeof CloudConnectionResourceSync.loadHeld> => {
          return CloudConnectionResourceSync.loadHeld({
            projectId: PROJECT,
            connectionId: CONNECTION,
          });
        },
      );

      expect(held.result).toHaveLength(3);
      for (const statement of held.statements) {
        expect(statement).not.toContain("cloudTags");
        expect(statement).not.toContain("cloudInventoryFingerprint");
      }
      expect(held.result[0]).not.toHaveProperty("cloudTags");

      const linked: Awaited<
        ReturnType<typeof CloudConnectionResourceSync.loadLinked>
      > = await CloudConnectionResourceSync.loadLinked({
        projectId: PROJECT,
        connectionId: CONNECTION,
      });

      expect(linked).toHaveLength(3);
      expect(linked[0]!.cloudTags).toEqual({
        team: "web",
        "cost-center": "1234",
      });
      expect(linked[0]!.cloudInventoryFingerprint).toMatch(/^[0-9a-f]{64}$/);
    }, 120_000);
  },
);
