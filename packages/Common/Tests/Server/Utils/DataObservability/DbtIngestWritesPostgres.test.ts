import Entities from "../../../../Models/DatabaseModels/Index";
import DataAsset from "../../../../Models/DatabaseModels/DataAsset";
import DataAssetLineage from "../../../../Models/DatabaseModels/DataAssetLineage";
import DataPipeline from "../../../../Models/DatabaseModels/DataPipeline";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import DatabaseService from "../../../../Server/Services/DatabaseService";
import DataAssetLineageService from "../../../../Server/Services/DataAssetLineageService";
import {
  DbtManifest,
  readDbtManifest,
} from "../../../../Server/Utils/DataObservability/DbtArtifacts";
import DbtIngest from "../../../../Server/Utils/DataObservability/DbtIngest";
import {
  getPipelineEdgeKey,
  PIPELINE_EDGE_SEEN_PRECISION_IN_SECONDS,
} from "../../../../Server/Utils/DataObservability/OpenLineageIngest";
import { UsageAsset } from "../../../../Server/Utils/DataObservability/TableUsageMatching";
import logger from "../../../../Server/Utils/Logger";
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
 * A DBT UPLOAD'S WRITES, COUNTED ON POSTGRES (#12296).
 *
 * DbtIngest.recordTables, through the real services, against real
 * DataAsset and DataAssetLineage tables, counted in the statements Postgres
 * is sent. A project of 1,000 models, each built from the three before it,
 * matched to 1,000 tables:
 *
 *   - its first upload reads the tables' descriptions (2 SELECTs), writes
 *     the 1,000 nodes in 1 UPDATE, reads back its 3,994 edges in 4 and
 *     creates them in 8 INSERTs: 15 statements, where every node and every
 *     edge was a statement of its own;
 *   - an upload an hour later moves every edge on, in 4 UPDATEs;
 *   - one ten minutes after that writes no edge at all;
 *   - an edge another event of the run keeps first is refused its INSERT
 *     by the table's unique key, and that INSERT's edges are created one
 *     at a time - every edge kept once, the rows alike;
 *   - a table whose row Postgres refuses (a NUL in dbt's description of
 *     it) is the only one not written, said as it was, and keeps no edges.
 *
 * Each table ends with the node and the description written one at a time
 * gave it: a description a person wrote stands, dbt's fills an empty one.
 *
 * The tables are made from the models, in a schema of their own that is
 * dropped afterwards: their columns as TypeORM types them, the lineage's
 * unique key, without the foreign keys. Every row is synthetic.
 *
 * Opt in with RUN_POSTGRES_DBT_INGEST_WRITES_TESTS=true against any
 * Postgres, e.g. from packages/Common:
 *
 *   RUN_POSTGRES_DBT_INGEST_WRITES_TESTS=true \
 *   DBT_INGEST_WRITES_TEST_DATABASE_HOST=127.0.0.1 \
 *   DBT_INGEST_WRITES_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=password \
 *   node node_modules/.bin/jest --runInBand \
 *     Tests/Server/Utils/DataObservability/DbtIngestWritesPostgres.test.ts --forceExit
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_DBT_INGEST_WRITES_TESTS"] === "true"
    ? describe
    : describe.skip;

const MODELS: number = 1000;

interface RecordTablesInput {
  projectId: ObjectID;
  manifest: DbtManifest;
  projectName: string;
  matched: Map<string, UsageAsset>;
  results: Map<string, unknown>;
  pipeline: DataPipeline;
  now: Date;
}

// A statement's kind: its first word, or two for transaction control.
const STATEMENT_KIND: RegExp =
  /^\s*(START TRANSACTION|RELEASE SAVEPOINT|[A-Z]+)/i;

// Each statement sent, by its kind: SELECT, UPDATE, INSERT, COMMIT, ...
function kindsOf(statements: Array<string>): Record<string, number> {
  const kinds: Record<string, number> = {};

  for (const statement of statements) {
    const kind: string = (
      STATEMENT_KIND.exec(statement)?.[1] || "?"
    ).toUpperCase();

    kinds[kind] = (kinds[kind] || 0) + 1;
  }

  return kinds;
}

describePostgres("a dbt upload's writes, counted on Postgres (#12296)", () => {
  const SCHEMA: string = `dbt_ingest_writes_${ObjectID.generate()
    .toString()
    .split("-")
    .join("")}`;
  const PROJECT_ID: ObjectID = ObjectID.generate();
  const PIPELINE_ID: ObjectID = ObjectID.generate();
  const STORE_ID: ObjectID = ObjectID.generate();
  const NOW: Date = new Date("2026-12-04T09:00:00.000Z");

  let database: DataSource;
  let assetIds: Array<string>;
  let errorSpy: SpyInstance<typeof logger.error>;
  let debugSpy: SpyInstance<typeof logger.debug>;

  // A model's table, its columns as TypeORM types them, without the foreign keys.
  async function createTable(
    model: typeof DataAsset | typeof DataAssetLineage,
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
  }

  /*
   * The project: model m<i> built from the three before it and from a
   * source OneUptime does not watch, every third described by dbt - with
   * `nulAt` described with a NUL in it - each matched to table i.
   */
  function project(nulAt?: number): {
    manifest: DbtManifest;
    matched: Map<string, UsageAsset>;
  } {
    const nodes: JSONObject = {};
    const matched: Map<string, UsageAsset> = new Map();

    for (let index: number = 0; index < MODELS; index++) {
      const uniqueId: string = `model.shop.m${index}`;
      const dependsOn: Array<string> = ["source.shop.raw.events"];

      for (let back: number = 1; back <= 3 && index - back >= 0; back++) {
        dependsOn.push(`model.shop.m${index - back}`);
      }

      nodes[uniqueId] = {
        unique_id: uniqueId,
        resource_type: "model",
        name: `m${index}`,
        database: "shop",
        schema: "public",
        package_name: "shop",
        depends_on: { nodes: dependsOn },
        tags: ["nightly", `t${index % 7}`],
        config: { materialized: index % 2 === 0 ? "table" : "view" },
        ...(index === nulAt
          ? { description: "A description with a NUL \u0000 in it." }
          : index % 3 === 0
            ? { description: `Model ${index}, as dbt describes it.` }
            : {}),
      };

      matched.set(uniqueId, {
        dataAssetId: assetIds[index]!,
        dataStoreId: STORE_ID.toString(),
        schemaName: "public",
        name: `m${index}`,
      });
    }

    return {
      manifest: readDbtManifest({
        metadata: { project_name: "shop", adapter_type: "postgres" },
        nodes: nodes,
        sources: {
          "source.shop.raw.events": {
            unique_id: "source.shop.raw.events",
            resource_type: "source",
            name: "events",
            database: "raw",
            schema: "raw",
          },
        },
      })!,
      matched: matched,
    };
  }

  // The edges the project keeps, by their keys, in order.
  function expectedEdgeKeys(skipped?: number): Array<string> {
    const keys: Array<string> = [];

    for (let index: number = 0; index < MODELS; index++) {
      if (index === skipped) {
        continue;
      }

      keys.push(
        getPipelineEdgeKey({
          upstreamDataAssetId: null,
          downstreamDataAssetId: assetIds[index]!,
          pipelineId: PIPELINE_ID,
        }),
      );

      for (let back: number = 1; back <= 3 && index - back >= 0; back++) {
        keys.push(
          getPipelineEdgeKey({
            upstreamDataAssetId: assetIds[index - back]!,
            downstreamDataAssetId: assetIds[index]!,
            pipelineId: PIPELINE_ID,
          }),
        );
      }
    }

    return keys;
  }

  async function upload(data: {
    now: Date;
    nulAt?: number;
  }): Promise<Record<string, number>> {
    const shop: ReturnType<typeof project> = project(data.nulAt);
    const pipeline: DataPipeline = new DataPipeline();
    pipeline._id = PIPELINE_ID.toString();

    const sent: { statements: Array<string> } = await statementsSentBy(
      async (): Promise<void> => {
        await (
          DbtIngest as unknown as {
            recordTables: (input: RecordTablesInput) => Promise<void>;
          }
        ).recordTables({
          projectId: PROJECT_ID,
          manifest: shop.manifest,
          projectName: "shop",
          matched: shop.matched,
          results: new Map(),
          pipeline: pipeline,
          now: data.now,
        });
      },
    );

    return kindsOf(sent.statements);
  }

  interface StoredEdge {
    id: string;
    edgeKey: string;
    firstSeenAt: string;
    lastSeenAt: string;
    // What createMany and create() both stamp on a row.
    stamps: JSONObject;
  }

  async function edges(): Promise<Map<string, StoredEdge>> {
    const rows: Array<StoredEdge> = await database.query(
      `SELECT "_id" AS "id", "edgeKey",
          to_char("firstSeenAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS "firstSeenAt",
          to_char("lastSeenAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS "lastSeenAt",
          to_jsonb(l) - '_id' - 'edgeKey' - 'upstreamDataAssetId' - 'downstreamDataAssetId'
            - 'createdAt' - 'updatedAt' - 'firstSeenAt' - 'lastSeenAt' AS "stamps"
        FROM "DataAssetLineage" l WHERE "projectId" = $1`,
      [PROJECT_ID.toString()],
    );

    return new Map(
      rows.map((row: StoredEdge): [string, StoredEdge] => {
        return [row.edgeKey, row];
      }),
    );
  }

  interface StoredTable {
    id: string;
    description: string | null;
    dbtNode: JSONObject | null;
  }

  async function tables(): Promise<Map<string, StoredTable>> {
    const rows: Array<StoredTable> = await database.query(
      `SELECT "_id" AS "id", "description", "dbtNode" FROM "DataAsset" WHERE "projectId" = $1`,
      [PROJECT_ID.toString()],
    );

    return new Map(
      rows.map((row: StoredTable): [string, StoredTable] => {
        return [row.id, row];
      }),
    );
  }

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host: process.env["DBT_INGEST_WRITES_TEST_DATABASE_HOST"] || "localhost",
      port: Number(
        process.env["DBT_INGEST_WRITES_TEST_DATABASE_PORT"] || "5400",
      ),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["DBT_INGEST_WRITES_TEST_DATABASE_NAME"] ||
        process.env["DATABASE_NAME"] ||
        "oneuptimedb",
      entities: Entities,
      schema: SCHEMA,
      synchronize: false,
      extra: { options: `-c search_path=${SCHEMA}`, max: 4 },
    });
    await database.initialize();
    await database.query(`CREATE SCHEMA "${SCHEMA}"`);
    await createTable(DataAsset);
    await createTable(DataAssetLineage);
    // The key two events of a run race for.
    await database.query(
      `CREATE UNIQUE INDEX ON "DataAssetLineage" ("projectId", "edgeKey")`,
    );
  }, 120_000);

  afterAll(async () => {
    if (database?.isInitialized) {
      await database.query(`DROP SCHEMA IF EXISTS "${SCHEMA}" CASCADE`);
      await database.destroy();
    }
  });

  beforeEach(async () => {
    await database.query(`TRUNCATE "DataAsset", "DataAssetLineage"`);

    errorSpy = jest.spyOn(logger, "error").mockImplementation((() => {
      return undefined;
    }) as never);
    debugSpy = jest.spyOn(logger, "debug").mockImplementation((() => {
      return undefined;
    }) as never);

    for (const level of ["info", "warn"] as const) {
      jest.spyOn(logger, level).mockImplementation((() => {
        return undefined;
      }) as never);
    }

    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(database);
    // A create through the ORM, as an edge refused its INSERT is made, tells no one.
    jest
      .spyOn(DatabaseService.prototype, "onTriggerRealtime")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(DatabaseService.prototype, "onTriggerWorkflow")
      .mockResolvedValue(undefined as never);

    // The project's tables, every fifth described by a person.
    assetIds = [];

    const rows: Array<Partial<DataAsset>> = [];

    for (let index: number = 0; index < MODELS; index++) {
      const id: string = ObjectID.generate().toString();
      assetIds.push(id);
      rows.push({
        _id: id,
        projectId: PROJECT_ID,
        dataStoreId: STORE_ID,
        dataStoreName: "warehouse",
        assetKey: `shop.public.m${index}`,
        schemaName: "public",
        name: `m${index}`,
        ...(index % 5 === 0
          ? { description: `What m${index} holds, as a person wrote it.` }
          : {}),
      });
    }

    await database.getRepository(DataAsset).insert(rows as Array<never>);
  }, 60_000);

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("a project of 1,000 models: its first upload writes the nodes in 1 statement and creates its 3,994 edges in 8 - 15 statements in all", async () => {
    const kinds: Record<string, number> = await upload({ now: NOW });

    /*
     * The tables' descriptions read 500 a query (2), the nodes written in
     * one UPDATE, the edges read back a thousand a query (4) and created
     * 500 an INSERT (8). Nothing else: no transaction around any of it.
     */
    expect(kinds).toEqual({ SELECT: 6, UPDATE: 1, INSERT: 8 });

    // Every table its node; dbt's description where nobody wrote one.
    const stored: Map<string, StoredTable> = await tables();

    expect(stored.size).toBe(MODELS);

    for (let index: number = 0; index < MODELS; index++) {
      const table: StoredTable = stored.get(assetIds[index]!)!;

      expect(table.dbtNode).toMatchObject({
        uniqueId: `model.shop.m${index}`,
        resourceType: "model",
        projectName: "shop",
        packageName: "shop",
        materialized: index % 2 === 0 ? "table" : "view",
        tags: ["nightly", `t${index % 7}`],
        readAt: NOW.toISOString(),
        lastRun: null,
      });
      expect({ index, description: table.description }).toEqual({
        index,
        description:
          index % 5 === 0
            ? `What m${index} holds, as a person wrote it.`
            : index % 3 === 0
              ? `Model ${index}, as dbt describes it.`
              : null,
      });
    }

    // Every edge, once, seen first and last now.
    const kept: Map<string, StoredEdge> = await edges();
    const expected: Array<string> = expectedEdgeKeys();

    expect(expected).toHaveLength(3994);
    expect(Array.from(kept.keys()).sort()).toEqual([...expected].sort());

    for (const edge of kept.values()) {
      expect(edge.firstSeenAt).toBe(NOW.toISOString());
      expect(edge.lastSeenAt).toBe(NOW.toISOString());
      expect(edge.stamps).toMatchObject({
        projectId: PROJECT_ID.toString(),
        dataPipelineId: PIPELINE_ID.toString(),
        source: "Pipeline",
        version: 1,
      });
    }

    expect(errorSpy).not.toHaveBeenCalled();
  }, 120_000);

  test("an upload an hour later moves every edge on, in 4 UPDATEs; one ten minutes after that writes no edge", async () => {
    await upload({ now: NOW });
    const first: Map<string, StoredEdge> = await edges();

    const hourLater: Date = new Date(
      NOW.getTime() + PIPELINE_EDGE_SEEN_PRECISION_IN_SECONDS * 1000,
    );

    expect(await upload({ now: hourLater })).toEqual({
      SELECT: 6,
      UPDATE: 1 + 4,
    });

    const moved: Map<string, StoredEdge> = await edges();

    expect(moved.size).toBe(3994);

    for (const [key, edge] of moved) {
      expect(edge.id).toBe(first.get(key)!.id);
      expect(edge.firstSeenAt).toBe(NOW.toISOString());
      expect(edge.lastSeenAt).toBe(hourLater.toISOString());
      // A hook-free write: the version is not moved on.
      expect(edge.stamps).toEqual(first.get(key)!.stamps);
    }

    const tenMinutesOn: Date = new Date(hourLater.getTime() + 10 * 60 * 1000);

    expect(await upload({ now: tenMinutesOn })).toEqual({
      SELECT: 6,
      UPDATE: 1,
    });

    for (const edge of (await edges()).values()) {
      expect(edge.lastSeenAt).toBe(hourLater.toISOString());
    }

    // The nodes are read now: written every upload.
    for (const table of (await tables()).values()) {
      expect(table.dbtNode!["readAt"]).toBe(tenMinutesOn.toISOString());
    }
  }, 120_000);

  test("an edge another event keeps first is refused its INSERT: that INSERT's edges are created one at a time, every edge kept once and alike", async () => {
    const expected: Array<string> = expectedEdgeKeys();
    // In the second INSERT of the first read: edges 500 to 999.
    const raced: string = expected[700]!;
    const racedId: string = ObjectID.generate().toString();
    const createMany: typeof DataAssetLineageService.createMany =
      DataAssetLineageService.createMany.bind(DataAssetLineageService);
    let calls: number = 0;

    jest
      .spyOn(DataAssetLineageService, "createMany")
      .mockImplementation(async (input: Parameters<typeof createMany>[0]) => {
        calls++;

        // Kept by another event of the run, after this one read the edges.
        if (calls === 2) {
          await database.query(
            `INSERT INTO "DataAssetLineage" ("_id", "projectId", "downstreamDataAssetId", "dataPipelineId", "source", "edgeKey", "firstSeenAt", "lastSeenAt", "version")
              VALUES ($1, $2, $3, $4, 'Pipeline', $5, $6, $6, 1)`,
            [
              racedId,
              PROJECT_ID.toString(),
              assetIds[0],
              PIPELINE_ID.toString(),
              raced,
              NOW,
            ],
          );
        }

        return await createMany(input);
      });

    const kinds: Record<string, number> = await upload({ now: NOW });

    /*
     * The 8 INSERTs of many, the refused one among them; the other event's
     * own; and the refused one's 500 edges created one at a time.
     */
    expect(kinds["INSERT"]).toBe(8 + 1 + 500);

    const kept: Map<string, StoredEdge> = await edges();

    expect(Array.from(kept.keys()).sort()).toEqual([...expected].sort());
    // The one kept first is the other event's.
    expect(kept.get(raced)!.id).toBe(racedId);

    // A row created alone is the row an INSERT of many creates.
    const alone: StoredEdge = kept.get(expected[701]!)!;
    const inMany: StoredEdge = kept.get(expected[1]!)!;

    expect(alone.stamps).toEqual(inMany.stamps);
    expect(alone.firstSeenAt).toBe(inMany.firstSeenAt);

    // Said as it was, and not as an error.
    expect(
      debugSpy.mock.calls.filter((call: Array<unknown>): boolean => {
        return String(call[0]).startsWith(
          `Data Observability: lineage edge ${raced} was not created: `,
        );
      }),
    ).toHaveLength(1);
    expect(errorSpy).not.toHaveBeenCalled();
  }, 120_000);

  test("a table Postgres refuses is the only one not written: it is said as it was, and keeps no edges", async () => {
    const kinds: Record<string, number> = await upload({ now: NOW, nulAt: 42 });

    // The UPDATE of all 1,000 refused, then each written alone.
    expect(kinds["UPDATE"]).toBe(1 + MODELS);

    const stored: Map<string, StoredTable> = await tables();

    for (let index: number = 0; index < MODELS; index++) {
      expect({
        index,
        uniqueId: stored.get(assetIds[index]!)!.dbtNode?.["uniqueId"] || null,
      }).toEqual({
        index,
        uniqueId: index === 42 ? null : `model.shop.m${index}`,
      });
    }

    const said: Array<string> = errorSpy.mock.calls
      .map((call: Array<unknown>): string => {
        return String(call[0]);
      })
      .filter((message: string): boolean => {
        return message.includes("could not record dbt node");
      });

    expect(said).toEqual([
      `Data Observability: could not record dbt node model.shop.m42 of project ${PROJECT_ID.toString()}`,
    ]);

    // Its edges are not kept; every other model's are.
    expect(Array.from((await edges()).keys()).sort()).toEqual(
      expectedEdgeKeys(42).sort(),
    );
  }, 120_000);
});
