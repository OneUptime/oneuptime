import CloudResource from "../../../Models/DatabaseModels/CloudResource";
import Entities from "../../../Models/DatabaseModels/Index";
import { AddCloudResourceLowerIdentifierAndNameIndexes1809188740000 } from "../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188740000-AddCloudResourceLowerIdentifierAndNameIndexes";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import CloudResourceService, {
  CloudMonitoredResourceFindOrCreateResult,
} from "../../../Server/Services/CloudResourceService";
import logger from "../../../Server/Utils/Logger";
import { CloudProvider } from "../../../Types/Cloud/CloudPlatform";
import {
  CloudMonitoredResource,
  CloudMonitoringSource,
  buildCloudMonitoredResourceIdentifier,
  getCloudMonitoredResourceNameCandidates,
} from "../../../Types/Cloud/CloudMonitoredResource";
import { CloudResourceKind } from "../../../Types/Cloud/CloudResourceKind";
import { JSONObject } from "../../../Types/JSON";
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
import { DataSource, EntityMetadata, QueryRunner } from "typeorm";
import { PostgresQueryRunner } from "typeorm/driver/postgres/PostgresQueryRunner";
import { ColumnMetadata } from "typeorm/metadata/ColumnMetadata";

/*
 * A CLOUD RESOURCE FOUND BY ITS IDENTIFIER, AND A NEW ONE'S NAME CHECKED,
 * IN ONE INDEX PROBE, ON POSTGRES (#12490).
 *
 * CloudResourceService finds a resource by its identifier, and checks a new
 * one's name, whatever their case: "projectId" = $1 AND LOWER(<column>) = $2
 * AND "deletedAt" IS NULL. Nothing indexed LOWER(...), so each lookup read
 * every resource of the project - at metric ingest's first contact with a
 * resource (findOrCreateMonitoredResource), for an environment OpenTelemetry
 * names (findOrCreateByResourceIdentifier), for a new resource's first free
 * name (findFreeName), and in the create's checks of both columns
 * (checkUniqueColumnBy). Run here through the service's own reads, against a
 * project holding 50,000 cloud resources (and another project's 5,000), and
 * planned by Postgres with the values each statement was sent with
 * (EXPLAIN ANALYZE):
 *
 *   - before AddCloudResourceLowerIdentifierAndNameIndexes1809188740000,
 *     each lookup reads at least the project's 50,000 rows;
 *   - after it, each reads through its index the one row it finds, or none:
 *     a resource already held, an environment named in another case, the
 *     free name of a new resource, and the create's two checks.
 *
 * Needs only a bare Postgres: CI's Common test job sets the flag for the
 * one test-setup.sh starts. The CloudResource table is made from the
 * model's column metadata with the indexes the model declares that these
 * reads could use, in a schema of its own (search_path holds only that
 * schema), dropped afterwards; the migration builds its indexes there.
 * Locally, against a throwaway container:
 *
 *   docker run -d --name cloud-resource-lookup-pg -e POSTGRES_PASSWORD=password \
 *     -e POSTGRES_DB=oneuptimedb -p 127.0.0.1:55436:5432 postgres:15
 *   RUN_POSTGRES_CLOUD_RESOURCE_LOOKUP_TESTS=true \
 *   CLOUD_RESOURCE_LOOKUP_TEST_DATABASE_HOST=127.0.0.1 \
 *   CLOUD_RESOURCE_LOOKUP_TEST_DATABASE_PORT=55436 \
 *   DATABASE_PASSWORD=password \
 *     npx jest --runInBand Tests/Server/Services/CloudResourceLookupPostgres.test.ts
 *   docker rm -f cloud-resource-lookup-pg
 */

const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_CLOUD_RESOURCE_LOOKUP_TESTS"] === "true"
    ? describe
    : describe.skip;

const SCHEMA: string = `cloud_resource_lookup_${process.pid}_${Date.now()}`;

const PROJECT: ObjectID = ObjectID.generate();
const OTHER_PROJECT: ObjectID = ObjectID.generate();
const ACCOUNT: string = "123456789012";

const PROJECT_RESOURCES: number = 50_000;
const OTHER_PROJECT_RESOURCES: number = 5_000;

const IDENTIFIER_INDEX: string =
  "IDX_CLOUD_RESOURCE_PROJECT_LOWER_RESOURCE_IDENTIFIER";
const NAME_INDEX: string = "IDX_CLOUD_RESOURCE_PROJECT_LOWER_NAME";

// An Azure Container Apps environment, as OpenTelemetry's attributes named it once.
const ENVIRONMENT_KEY: string =
  "azure_container_apps|0b1f6471-1bf0-4dda-aec3-111122223333|eastus";

// A read, as TypeORM sends one: what the planner is asked about.
const SELECT_STATEMENT: RegExp = /^\s*SELECT/i;

// A statement a service sent, with its values.
interface Sent {
  sql: string;
  parameters: Array<unknown>;
}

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

// Each index a plan reads, by name, wherever in the plan.
function indexesInPlan(node: JSONObject): Array<string> {
  const own: Array<string> =
    typeof node["Index Name"] === "string"
      ? [node["Index Name"] as string]
      : [];

  return own.concat(
    ((node["Plans"] as Array<JSONObject> | undefined) || []).flatMap(
      (child: JSONObject): Array<string> => {
        return indexesInPlan(child);
      },
    ),
  );
}

/*
 * The table rows a plan's scans read: each scan's rows, those it kept and
 * those its filter dropped, over all its loops (a parallel scan's figures
 * are per loop). A bitmap's index part reads no table row; its heap part
 * counts them.
 */
function rowsScanned(node: JSONObject): number {
  const type: string = String(node["Node Type"]);
  const own: number =
    type.endsWith("Scan") && type !== "Bitmap Index Scan"
      ? (Number(node["Actual Rows"] || 0) +
          Number(node["Rows Removed by Filter"] || 0)) *
        Number(node["Actual Loops"] || 1)
      : 0;

  return (
    own +
    ((node["Plans"] as Array<JSONObject> | undefined) || []).reduce(
      (total: number, child: JSONObject): number => {
        return total + rowsScanned(child);
      },
      0,
    )
  );
}

/*
 * Every SELECT `run` sends to Postgres, with its values: counted at
 * PostgresQueryRunner.query, which every statement TypeORM sends goes
 * through.
 */
async function readsSentBy<T>(
  run: () => Promise<T>,
): Promise<{ result: T; reads: Array<Sent> }> {
  const sent: Array<Sent> = [];
  const realQuery: PostgresQueryRunner["query"] =
    PostgresQueryRunner.prototype.query;

  PostgresQueryRunner.prototype.query = function (
    this: PostgresQueryRunner,
    ...args: Parameters<PostgresQueryRunner["query"]>
  ): ReturnType<PostgresQueryRunner["query"]> {
    sent.push({
      sql: String(args[0]),
      parameters: (args[1] as Array<unknown> | undefined) || [],
    });
    return realQuery.apply(this, args);
  };

  try {
    const result: T = await run();

    return {
      result,
      reads: sent.filter((statement: Sent): boolean => {
        return SELECT_STATEMENT.test(statement.sql);
      }),
    };
  } finally {
    PostgresQueryRunner.prototype.query = realQuery;
  }
}

// The service's own private steps of a create, as the tests reach them.
type CreateSteps = {
  findFreeName: (
    projectId: ObjectID,
    candidates: Array<string>,
  ) => Promise<string | null>;
  checkUniqueColumnBy: (createBy: {
    data: CloudResource;
    props: { isRoot: boolean };
  }) => Promise<unknown>;
};

const createSteps: CreateSteps = CloudResourceService as unknown as CreateSteps;

describePostgres(
  "a cloud resource found by its identifier, and a new one's name checked, on Postgres",
  () => {
    let database: DataSource;
    let heldId: string;
    let environmentId: string;

    // What Postgres does for a statement, with the values it was sent.
    async function planOf(read: Sent): Promise<JSONObject> {
      const rows: Array<{ "QUERY PLAN": Array<{ Plan: JSONObject }> }> =
        await database.query(
          `EXPLAIN (ANALYZE, FORMAT JSON) ${read.sql}`,
          read.parameters,
        );

      return rows[0]!["QUERY PLAN"][0]!.Plan;
    }

    // `count` resources of the project, in one statement: lower-case identifiers as ingest builds them.
    async function seed(projectId: ObjectID, count: number): Promise<void> {
      await database.query(
        `INSERT INTO "CloudResource"
          ("_id", "projectId", "name", "resourceIdentifier", "cloudResourceKind", "isArchived")
        SELECT gen_random_uuid(), $1, 'queue-' || g,
          'aws:' || substr(md5('identity-' || g), 1, 32) || substr(md5('key-' || g), 1, 8),
          $2, false
        FROM generate_series(1, $3::int) AS g`,
        [projectId.toString(), CloudResourceKind.Resource, count],
      );
    }

    async function insertOne(row: {
      projectId: ObjectID;
      name: string;
      resourceIdentifier: string;
      kind: CloudResourceKind;
    }): Promise<string> {
      const id: string = ObjectID.generate().toString();

      await database.query(
        `INSERT INTO "CloudResource"
          ("_id", "projectId", "name", "resourceIdentifier", "cloudResourceKind", "isArchived")
        VALUES ($1, $2, $3, $4, $5, false)`,
        [
          id,
          row.projectId.toString(),
          row.name,
          row.resourceIdentifier,
          row.kind,
        ],
      );

      return id;
    }

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["CLOUD_RESOURCE_LOOKUP_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["CLOUD_RESOURCE_LOOKUP_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["CLOUD_RESOURCE_LOOKUP_TEST_DATABASE_NAME"] ||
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

      // What the model indexes by project, as production holds it: the unique identifier, and archived.
      await database.query(
        `CREATE UNIQUE INDEX ON "CloudResource" ("projectId", "resourceIdentifier")`,
      );
      await database.query(
        `CREATE INDEX ON "CloudResource" ("projectId", "isArchived")`,
      );

      await seed(PROJECT, PROJECT_RESOURCES);
      await seed(OTHER_PROJECT, OTHER_PROJECT_RESOURCES);

      // The queue ingest finds again, and another project's row of the same resource.
      const orders: CloudMonitoredResource = queue("orders");
      heldId = await insertOne({
        projectId: PROJECT,
        name: "orders",
        resourceIdentifier: buildCloudMonitoredResourceIdentifier(orders),
        kind: CloudResourceKind.Resource,
      });
      await insertOne({
        projectId: OTHER_PROJECT,
        name: "orders",
        resourceIdentifier: buildCloudMonitoredResourceIdentifier(orders),
        kind: CloudResourceKind.Resource,
      });
      environmentId = await insertOne({
        projectId: PROJECT,
        name: "Azure Container Apps · eastus",
        resourceIdentifier: ENVIRONMENT_KEY,
        kind: CloudResourceKind.Environment,
      });

      await database.query(`ANALYZE "CloudResource"`);

      expect(
        (await database.query("SELECT current_schema()"))[0].current_schema,
      ).toBe(SCHEMA);
    }, 300_000);

    afterAll(async () => {
      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${SCHEMA}" CASCADE`);
        await database.destroy();
      }
    });

    beforeEach(() => {
      for (const level of ["debug", "info", "warn", "error"] as const) {
        jest.spyOn(logger, level).mockImplementation((() => {
          return undefined;
        }) as never);
      }

      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database);
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    // The one SELECT a first contact with a resource already held sends.
    async function firstContactRead(): Promise<Sent> {
      const contact: {
        result: CloudMonitoredResourceFindOrCreateResult;
        reads: Array<Sent>;
      } = await readsSentBy(
        (): Promise<CloudMonitoredResourceFindOrCreateResult> => {
          return CloudResourceService.findOrCreateMonitoredResource({
            projectId: PROJECT,
            resource: queue("orders"),
          });
        },
      );

      // The project's own row, not another project's of the same resource.
      expect(contact.result.created).toBe(false);
      expect(contact.result.cloudResource!.id!.toString()).toBe(heldId);
      expect(contact.reads).toHaveLength(1);

      return contact.reads[0]!;
    }

    // The two COUNTs the create's checks send for a new resource's name and identifier.
    async function createCheckReads(): Promise<Array<Sent>> {
      const draft: CloudResource = new CloudResource();
      draft.projectId = PROJECT;
      draft.name = "payments-dlq";
      draft.resourceIdentifier = buildCloudMonitoredResourceIdentifier(
        queue("payments-dlq"),
      );

      const checks: { result: unknown; reads: Array<Sent> } = await readsSentBy(
        (): Promise<unknown> => {
          return createSteps.checkUniqueColumnBy({
            data: draft,
            props: { isRoot: true },
          });
        },
      );

      expect(checks.reads).toHaveLength(2);
      expect(
        checks.reads.map((read: Sent): string => {
          return read.sql.includes(`LOWER("CloudResource"."name")`)
            ? "name"
            : "resourceIdentifier";
        }),
      ).toEqual(expect.arrayContaining(["name", "resourceIdentifier"]));

      return checks.reads;
    }

    describe("before the migration", () => {
      test("first contact with a resource already held reads every resource of the project", async () => {
        const plan: JSONObject = await planOf(await firstContactRead());

        expect(indexesInPlan(plan)).not.toContain(IDENTIFIER_INDEX);
        expect(rowsScanned(plan)).toBeGreaterThanOrEqual(PROJECT_RESOURCES);
      }, 120_000);

      test("each of the create's checks reads every resource of the project too", async () => {
        for (const read of await createCheckReads()) {
          expect(rowsScanned(await planOf(read))).toBeGreaterThanOrEqual(
            PROJECT_RESOURCES,
          );
        }
      }, 120_000);
    });

    describe("after the migration", () => {
      beforeAll(async () => {
        const runner: QueryRunner = database.createQueryRunner();

        try {
          await new AddCloudResourceLowerIdentifierAndNameIndexes1809188740000().up(
            runner,
          );
        } finally {
          await runner.release();
        }

        // The planner's figures for the indexed expressions.
        await database.query(`ANALYZE "CloudResource"`);
      }, 300_000);

      test("its indexes are built valid, on the lower-cased values of the rows in service", async () => {
        const indexes: Array<{
          name: string;
          valid: boolean;
          definition: string;
        }> = await database.query(
          `SELECT c.relname AS "name", x.indisvalid AS "valid",
                pg_get_indexdef(x.indexrelid) AS "definition"
            FROM pg_index x
            JOIN pg_class c ON c.oid = x.indexrelid
            WHERE x.indrelid = '"CloudResource"'::regclass AND c.relname = ANY($1)
            ORDER BY c.relname`,
          [[IDENTIFIER_INDEX, NAME_INDEX]],
        );

        expect(
          indexes.map((index: { name: string; valid: boolean }) => {
            return [index.name, index.valid];
          }),
        ).toEqual([
          [NAME_INDEX, true],
          [IDENTIFIER_INDEX, true],
        ]);
        expect(indexes[0]!.definition).toContain(
          `("projectId", lower((name)::text)) WHERE ("deletedAt" IS NULL)`,
        );
        expect(indexes[1]!.definition).toContain(
          `("projectId", lower(("resourceIdentifier")::text)) WHERE ("deletedAt" IS NULL)`,
        );
      });

      test("first contact with a resource already held reads its one row of the project's 50,000, through the identifier index", async () => {
        const plan: JSONObject = await planOf(await firstContactRead());

        expect(indexesInPlan(plan)).toContain(IDENTIFIER_INDEX);
        expect(rowsScanned(plan)).toBe(1);
      }, 120_000);

      test("an environment OpenTelemetry names in another case is the one already held, found through the index", async () => {
        const named: { result: CloudResource; reads: Array<Sent> } =
          await readsSentBy((): Promise<CloudResource> => {
            return CloudResourceService.findOrCreateByResourceIdentifier({
              projectId: PROJECT,
              resourceIdentifier:
                "AZURE_CONTAINER_APPS|0B1F6471-1BF0-4DDA-AEC3-111122223333|EastUS",
            });
          });

        expect(named.result.id!.toString()).toBe(environmentId);
        expect(named.reads).toHaveLength(1);

        const plan: JSONObject = await planOf(named.reads[0]!);

        expect(indexesInPlan(plan)).toContain(IDENTIFIER_INDEX);
        expect(rowsScanned(plan)).toBe(1);
      }, 120_000);

      test("a new resource's first free name is found through the name index: one probe per candidate, the taken one whatever its case", async () => {
        const candidates: Array<string> =
          getCloudMonitoredResourceNameCandidates({
            ...queue("ORDERS"),
          });
        const free: { result: string | null; reads: Array<Sent> } =
          await readsSentBy((): Promise<string | null> => {
            return createSteps.findFreeName(PROJECT, candidates);
          });

        // "ORDERS" is the row named "orders"; the next candidate is free.
        expect(candidates[0]).toBe("ORDERS");
        expect(free.result).toBe(candidates[1]);
        expect(free.reads).toHaveLength(2);

        const scanned: Array<number> = [];

        for (const read of free.reads) {
          const plan: JSONObject = await planOf(read);

          expect(indexesInPlan(plan)).toContain(NAME_INDEX);
          scanned.push(rowsScanned(plan));
        }

        expect(scanned).toEqual([1, 0]);
      }, 120_000);

      test("the create's checks of a new resource's name and identifier read no row, each through its index", async () => {
        for (const read of await createCheckReads()) {
          const plan: JSONObject = await planOf(read);

          expect(indexesInPlan(plan)).toContain(
            read.sql.includes(`LOWER("CloudResource"."name")`)
              ? NAME_INDEX
              : IDENTIFIER_INDEX,
          );
          expect(rowsScanned(plan)).toBe(0);
        }
      }, 120_000);

      test("a soft-deleted resource is in neither index, so neither lookup finds it", async () => {
        const deletedId: string = await insertOne({
          projectId: PROJECT,
          name: "retired-queue",
          resourceIdentifier: "aws:retired0000000000000000000000000000000",
          kind: CloudResourceKind.Resource,
        });
        await database.query(
          `UPDATE "CloudResource" SET "deletedAt" = now() WHERE "_id" = $1`,
          [deletedId],
        );

        const draft: CloudResource = new CloudResource();
        draft.projectId = PROJECT;
        draft.name = "Retired-Queue";
        draft.resourceIdentifier = "AWS:RETIRED0000000000000000000000000000000";

        // The create's checks pass: the only rows of the name and identifier are deleted.
        await expect(
          createSteps.checkUniqueColumnBy({
            data: draft,
            props: { isRoot: true },
          }),
        ).resolves.toBeDefined();

        const inIndexes: Array<{ count: number }> = await database.query(
          `SELECT COUNT(*)::int AS "count" FROM "CloudResource"
          WHERE "projectId" = $1 AND LOWER("resourceIdentifier") = $2 AND "deletedAt" IS NULL`,
          [PROJECT.toString(), "aws:retired0000000000000000000000000000000"],
        );

        expect(inIndexes[0]!.count).toBe(0);
      }, 120_000);
    });
  },
);
