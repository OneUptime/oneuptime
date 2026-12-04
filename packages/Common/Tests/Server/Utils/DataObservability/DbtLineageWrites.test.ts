import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import DataAsset from "../../../../Models/DatabaseModels/DataAsset";
import DataAssetLineage from "../../../../Models/DatabaseModels/DataAssetLineage";
import DataPipeline from "../../../../Models/DatabaseModels/DataPipeline";
import DataAssetLineageService from "../../../../Server/Services/DataAssetLineageService";
import DataAssetService from "../../../../Server/Services/DataAssetService";
import {
  DbtManifest,
  DbtNodeResult,
  DbtResultStatus,
  DbtTable,
  readDbtManifest,
} from "../../../../Server/Utils/DataObservability/DbtArtifacts";
import DbtIngest, {
  buildDataAssetDbtNode,
  DBT_LINEAGE_EDGES_PER_UPSERT,
  DBT_NODES_PER_WRITE,
  MAX_DBT_LINEAGE_EDGES,
} from "../../../../Server/Utils/DataObservability/DbtIngest";
import OpenLineageIngest, {
  getPipelineEdgeKey,
  LINEAGE_EDGES_PER_INSERT,
  LineageEdgeToKeep,
  PIPELINE_EDGE_SEEN_PRECISION_IN_SECONDS,
} from "../../../../Server/Utils/DataObservability/OpenLineageIngest";
import { UsageAsset } from "../../../../Server/Utils/DataObservability/TableUsageMatching";
import logger from "../../../../Server/Utils/Logger";
import { RULE_SET_MODELS } from "../../../../Server/Utils/Rules/RuleSetCache";
import TelemetryConfigVersions from "../../../../Server/Utils/Telemetry/TelemetryConfigVersions";
import {
  DataColumnMapping,
  mergeColumnMappings,
} from "../../../../Types/DataObservability/DataColumnLineage";
import DataAssetLineageSource from "../../../../Types/DataObservability/DataAssetLineageSource";
import { DBT_TABLE_RESOURCE_TYPES } from "../../../../Types/DataObservability/DbtArtifact";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";

/*
 * A DBT UPLOAD'S TABLES AND LINEAGE ARE WRITTEN IN A FEW STATEMENTS, NOT A
 * STATEMENT EACH (#12296).
 *
 * Every table an upload matched is written its dbt node, and every model
 * its edges: the pipeline writing it, and each matched table it is built
 * from. Each was written on its own - a project of 1,000 models built from
 * 3,000 tables cost 1,000 UPDATEs of its nodes, a read of each of its 3,994
 * edges and an INSERT or an UPDATE of each, on every dbt run, all while its
 * upload waited. Its nodes are now written DBT_NODES_PER_WRITE a statement,
 * its edges read back DBT_LINEAGE_EDGES_PER_UPSERT a query, the new ones
 * created LINEAGE_EDGES_PER_INSERT an INSERT and the ones moved on in one
 * UPDATE a read - and every table and edge ends as it did written one at a
 * time: the same node and description, the same edges created, moved on or
 * left, and the same said of what could not be written.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12296000-0000-4000-8000-000000000001",
);
const PIPELINE_ID: ObjectID = new ObjectID(
  "12296000-0000-4000-8000-000000000002",
);
const STORE_ID: string = "12296000-0000-4000-8000-000000000003";
const NOW: Date = new Date("2026-12-03T12:00:00.000Z");

interface RecordTablesInput {
  projectId: ObjectID;
  manifest: DbtManifest;
  projectName: string;
  matched: Map<string, UsageAsset>;
  results: Map<string, DbtNodeResult>;
  pipeline: DataPipeline;
  now: Date;
}

const recordTables: (data: RecordTablesInput) => Promise<void> = (
  data: RecordTablesInput,
): Promise<void> => {
  return (
    DbtIngest as unknown as {
      recordTables: (input: RecordTablesInput) => Promise<void>;
    }
  ).recordTables(data);
};

function assetIdOf(index: number): string {
  return `12296000-0000-4000-9000-${String(index).padStart(12, "0")}`;
}

interface DbtProject {
  manifest: DbtManifest;
  matched: Map<string, UsageAsset>;
}

/*
 * A project of `models` models, each built from the three before it and
 * from a source no store of OneUptime's holds, every third described by
 * dbt - and the tables OneUptime matched, every model. With a source over
 * the table of each model in `sourcesOver`, described by dbt too and
 * matched to that model's table: right after the model when `rightAfter`
 * names it, after every model otherwise.
 */
function project(
  models: number,
  options?: { sourcesOver?: Array<number>; rightAfter?: Set<number> },
): DbtProject {
  const nodes: JSONObject = {};
  const sources: JSONObject = {
    "source.shop.raw.events": {
      unique_id: "source.shop.raw.events",
      resource_type: "source",
      name: "events",
      database: "raw",
      schema: "raw",
    },
  };
  const matched: Map<string, UsageAsset> = new Map();
  const matchedLater: Array<[string, UsageAsset]> = [];

  for (let index: number = 0; index < models; index++) {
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
      ...(index % 3 === 0
        ? { description: `Model ${index}, as dbt describes it.` }
        : {}),
    };

    const asset: UsageAsset = {
      dataAssetId: assetIdOf(index),
      dataStoreId: STORE_ID,
      schemaName: "public",
      name: `m${index}`,
    };

    matched.set(uniqueId, asset);

    if (options?.sourcesOver?.includes(index)) {
      const sourceId: string = `source.shop.public.m${index}`;

      sources[sourceId] = {
        unique_id: sourceId,
        resource_type: "source",
        name: `m${index}`,
        database: "shop",
        schema: "public",
        description: `The table m${index}, as a source.`,
      };

      if (options.rightAfter?.has(index)) {
        matched.set(sourceId, asset);
      } else {
        matchedLater.push([sourceId, asset]);
      }
    }
  }

  for (const [sourceId, asset] of matchedLater) {
    matched.set(sourceId, asset);
  }

  return {
    manifest: readDbtManifest({
      metadata: { project_name: "shop", adapter_type: "postgres" },
      nodes: nodes,
      sources: sources,
    })!,
    matched: matched,
  };
}

/*
 * The edges an upload keeps, in the order it kept them one at a time: for
 * each model, the pipeline writing it, then each matched table it is built
 * from - at most MAX_DBT_LINEAGE_EDGES.
 */
interface KeptEdge {
  key: string;
  // The dbt node whose edge it is.
  table: string;
}

function edgesOneByOne(data: {
  manifest: DbtManifest;
  matched: Map<string, UsageAsset>;
  skipped?: Set<string>;
}): Array<KeptEdge> {
  const keys: Array<KeptEdge> = [];

  for (const [uniqueId, asset] of data.matched) {
    const table: DbtTable = data.manifest.tables.get(uniqueId)!;

    // A source is read by the project, never written by it.
    if (
      data.skipped?.has(uniqueId) ||
      !DBT_TABLE_RESOURCE_TYPES.includes(table.resourceType)
    ) {
      continue;
    }

    const upstreams: Array<string | null> = [null];

    for (const dependency of table.dependsOn) {
      const upstream: UsageAsset | undefined = data.matched.get(dependency);

      if (upstream && upstream.dataAssetId !== asset.dataAssetId) {
        upstreams.push(upstream.dataAssetId);
      }
    }

    for (const upstreamDataAssetId of upstreams) {
      if (keys.length >= MAX_DBT_LINEAGE_EDGES) {
        return keys;
      }

      keys.push({
        key: getPipelineEdgeKey({
          upstreamDataAssetId,
          downstreamDataAssetId: asset.dataAssetId,
          pipelineId: PIPELINE_ID,
        }),
        table: uniqueId,
      });
    }
  }

  return keys;
}

function edgesKeptOneByOne(data: {
  manifest: DbtManifest;
  matched: Map<string, UsageAsset>;
  skipped?: Set<string>;
}): Array<string> {
  return edgesOneByOne(data).map((edge: KeptEdge): string => {
    return edge.key;
  });
}

// The values a QueryHelper.any read asks for.
function valuesOf(operator: unknown): Array<string> {
  const parameters: Record<string, unknown> = (
    operator as { objectLiteralParameters: Record<string, unknown> }
  ).objectLiteralParameters;

  return Object.values(parameters)[0] as Array<string>;
}

// A row a write names, and what it writes there.
interface RowWrite {
  id: string;
  data: JSONObject;
}

function rowWritesOf(
  rows: Array<{ id: ObjectID; data: JSONObject }>,
): Array<RowWrite> {
  return rows.map((row: { id: ObjectID; data: JSONObject }): RowWrite => {
    return { id: row.id.toString(), data: row.data };
  });
}

function edgeKeysOf(rows: Array<DataAssetLineage>): Array<string> {
  return rows.map((row: DataAssetLineage): string => {
    return row.edgeKey!;
  });
}

// Each read of the edges kept, by the keys it asked for.
let lineageReads: Array<Array<string>>;
// Each INSERT of new edges tried, by their keys.
let inserts: Array<Array<string>>;
// Each edge created on its own, by its key.
let createdAlone: Array<string>;
// Every edge created, in the order it was.
let created: Array<DataAssetLineage>;
// Each UPDATE moving kept edges on, by its rows.
let lineageUpdates: Array<Array<RowWrite>>;
// Each kept edge moved on with a statement of its own.
let lineageWrittenAlone: Array<RowWrite>;
// The edges kept before, by their keys.
let kept: Map<string, DataAssetLineage>;
// The keys another event of the run kept first: their INSERT is refused.
let refusedEdges: Set<string>;
let failingLineageUpdates: boolean;
// Each UPDATE of dbt nodes tried, by its rows.
let nodeStatements: Array<Array<RowWrite>>;
// Each dbt node written with a statement of its own.
let nodesWrittenAlone: Array<RowWrite>;
// Every node write that landed, in the order it did.
let nodeWritesLanded: Array<RowWrite>;
// The tables whose row is locked: a statement naming one fails.
let failingNodes: Set<string>;
// The tables with a description a person wrote.
let personDescribed: Set<string>;
let failingReads: Set<number>;
let errorSpy: SpyInstance<typeof logger.error>;
let debugSpy: SpyInstance<typeof logger.debug>;

function pipeline(): DataPipeline {
  const row: DataPipeline = new DataPipeline();
  row._id = PIPELINE_ID.toString();
  return row;
}

async function upload(
  data: DbtProject & { results?: Map<string, DbtNodeResult> },
): Promise<void> {
  await recordTables({
    projectId: PROJECT_ID,
    manifest: data.manifest,
    projectName: "shop",
    matched: data.matched,
    results: data.results || new Map(),
    pipeline: pipeline(),
    now: NOW,
  });
}

// What each table holds after an upload, as the node writes that landed left it.
function tablesWritten(): Map<string, JSONObject> {
  const tables: Map<string, JSONObject> = new Map();

  for (const write of nodeWritesLanded) {
    tables.set(write.id, { ...(tables.get(write.id) || {}), ...write.data });
  }

  return tables;
}

/*
 * What each table held after an upload that wrote its nodes one at a time,
 * as it did before - and the nodes it said it could not record.
 */
function tablesOneByOne(
  data: DbtProject & {
    results?: Map<string, DbtNodeResult>;
    failing?: Set<string>;
  },
): { tables: Map<string, JSONObject>; said: Array<string> } {
  const described: Set<string> = new Set(personDescribed);
  const tables: Map<string, JSONObject> = new Map();
  const said: Array<string> = [];

  for (const [uniqueId, asset] of data.matched) {
    if (data.failing?.has(asset.dataAssetId)) {
      said.push(uniqueId);
      continue;
    }

    const table: DbtTable = data.manifest.tables.get(uniqueId)!;

    tables.set(asset.dataAssetId, {
      ...(tables.get(asset.dataAssetId) || {}),
      dbtNode: buildDataAssetDbtNode({
        table,
        projectName: "shop",
        result: data.results?.get(uniqueId),
        readAt: NOW,
      }) as unknown as JSONObject,
      ...(table.description && !described.has(asset.dataAssetId)
        ? { description: table.description }
        : {}),
    });
    described.add(asset.dataAssetId);
  }

  return { tables, said };
}

// The dbt nodes an upload said it could not record.
function nodesSaid(): Array<string> {
  return errorSpy.mock.calls
    .map((call: Array<unknown>): string => {
      return String(call[0]);
    })
    .filter((message: string): boolean => {
      return message.includes("could not record dbt node ");
    })
    .map((message: string): string => {
      return message.split("could not record dbt node ")[1]!.split(" ")[0]!;
    });
}

beforeEach(() => {
  lineageReads = [];
  inserts = [];
  createdAlone = [];
  created = [];
  lineageUpdates = [];
  lineageWrittenAlone = [];
  kept = new Map();
  refusedEdges = new Set();
  failingLineageUpdates = false;
  nodeStatements = [];
  nodesWrittenAlone = [];
  nodeWritesLanded = [];
  failingNodes = new Set();
  personDescribed = new Set();
  failingReads = new Set();

  errorSpy = jest.spyOn(logger, "error").mockImplementation((() => {
    return undefined;
  }) as never);
  debugSpy = jest.spyOn(logger, "debug").mockImplementation((() => {
    return undefined;
  }) as never);

  // The tables a person described, of those asked for.
  jest.spyOn(DataAssetService, "findBy").mockImplementation((async (input: {
    query: { _id: unknown };
  }): Promise<Array<DataAsset>> => {
    return valuesOf(input.query._id)
      .filter((id: string): boolean => {
        return personDescribed.has(id);
      })
      .map((id: string): DataAsset => {
        const asset: DataAsset = new DataAsset();
        asset._id = id;
        asset.description = "A person's own words.";
        return asset;
      });
  }) as never);
  jest
    .spyOn(DataAssetService, "updateManyByIdWithoutHooks")
    .mockImplementation((async (input: {
      rows: Array<{ id: ObjectID; data: JSONObject }>;
    }): Promise<void> => {
      const rows: Array<RowWrite> = rowWritesOf(input.rows);
      nodeStatements.push(rows);

      // One locked row fails the statement, and none of its rows is written.
      if (
        rows.some((row: RowWrite): boolean => {
          return failingNodes.has(row.id);
        })
      ) {
        throw new Error("the row is locked");
      }

      nodeWritesLanded.push(...rows);
    }) as never);
  jest
    .spyOn(DataAssetService, "updateColumnsByIdWithoutHooks")
    .mockImplementation((async (input: {
      id: ObjectID;
      data: JSONObject;
    }): Promise<void> => {
      const row: RowWrite = { id: input.id.toString(), data: input.data };
      nodesWrittenAlone.push(row);

      if (failingNodes.has(row.id)) {
        throw new Error("the row is locked");
      }

      nodeWritesLanded.push(row);
    }) as never);

  // The lineage table, as the queries an upload makes find and change it.
  jest
    .spyOn(DataAssetLineageService, "findAllBy")
    .mockImplementation((async (input: {
      query: { edgeKey: unknown };
    }): Promise<Array<DataAssetLineage>> => {
      const keys: Array<string> = valuesOf(input.query.edgeKey);
      lineageReads.push(keys);

      if (failingReads.has(lineageReads.length)) {
        throw new Error("the connection was reset");
      }

      return keys
        .map((key: string) => {
          return kept.get(key);
        })
        .filter((row: DataAssetLineage | undefined) => {
          return row !== undefined;
        }) as Array<DataAssetLineage>;
    }) as never);
  jest
    .spyOn(DataAssetLineageService, "createMany")
    .mockImplementation((async (input: {
      items: Array<DataAssetLineage>;
    }): Promise<Array<DataAssetLineage>> => {
      inserts.push(edgeKeysOf(input.items));

      // One key kept first fails the INSERT, and none of its rows is created.
      if (
        input.items.some((row: DataAssetLineage): boolean => {
          return refusedEdges.has(row.edgeKey!);
        })
      ) {
        throw new Error(
          'duplicate key value violates unique constraint "IDX_DataAssetLineage_projectId_edgeKey"',
        );
      }

      created.push(...input.items);
      return input.items;
    }) as never);
  jest
    .spyOn(DataAssetLineageService, "create")
    .mockImplementation((async (input: {
      data: DataAssetLineage;
    }): Promise<DataAssetLineage> => {
      createdAlone.push(input.data.edgeKey!);

      if (refusedEdges.has(input.data.edgeKey!)) {
        throw new Error(
          'duplicate key value violates unique constraint "IDX_DataAssetLineage_projectId_edgeKey"',
        );
      }

      created.push(input.data);
      return input.data;
    }) as never);
  jest
    .spyOn(DataAssetLineageService, "updateManyByIdWithoutHooks")
    .mockImplementation((async (input: {
      rows: Array<{ id: ObjectID; data: JSONObject }>;
    }): Promise<void> => {
      lineageUpdates.push(rowWritesOf(input.rows));

      if (failingLineageUpdates) {
        throw new Error("canceling statement due to statement timeout");
      }
    }) as never);
  jest
    .spyOn(DataAssetLineageService, "updateColumnsByIdWithoutHooks")
    .mockImplementation((async (input: {
      id: ObjectID;
      data: JSONObject;
    }): Promise<void> => {
      lineageWrittenAlone.push({ id: input.id.toString(), data: input.data });
    }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a dbt upload's tables and lineage", () => {
  test("of 1,000 models built from 3,000 tables: the nodes in one statement, and the 3,994 edges read back in 4 and created in 8 - where each was a statement of its own", async () => {
    const shop: DbtProject = project(1000);
    const expected: Array<string> = edgesKeptOneByOne(shop);

    // The pipeline writing each model, and the three models before it.
    expect(expected).toHaveLength(1000 + 3 * 1000 - 6);

    await upload(shop);

    // Every node in one statement, where each was a statement of its own.
    expect(DBT_NODES_PER_WRITE).toBe(1000);
    expect(nodeStatements).toHaveLength(1);
    expect(nodeStatements[0]).toHaveLength(1000);
    expect(nodesWrittenAlone).toEqual([]);
    expect(tablesWritten()).toEqual(tablesOneByOne(shop).tables);

    // One read per thousand edges: 4, where each edge was a read of its own.
    expect(lineageReads).toHaveLength(
      Math.ceil(expected.length / DBT_LINEAGE_EDGES_PER_UPSERT),
    );
    expect(lineageReads.flat()).toEqual(expected);

    for (const keys of lineageReads) {
      expect(keys.length).toBeLessThanOrEqual(DBT_LINEAGE_EDGES_PER_UPSERT);
    }

    // Each read's new edges in INSERTs of 500: 8, where each edge was one.
    expect(LINEAGE_EDGES_PER_INSERT).toBe(500);
    expect(inserts).toHaveLength(8);
    expect(
      inserts.map((keys: Array<string>): number => {
        return keys.length;
      }),
    ).toEqual([500, 500, 500, 500, 500, 500, 500, 494]);
    expect(createdAlone).toEqual([]);

    // Every edge created, once, as it was created on its own.
    expect(edgeKeysOf(created)).toEqual(expected);

    for (const row of created) {
      expect(row.projectId!.toString()).toBe(PROJECT_ID.toString());
      expect(row.dataPipelineId!.toString()).toBe(PIPELINE_ID.toString());
      expect(row.source).toBe(DataAssetLineageSource.Pipeline);
      expect(row.firstSeenAt).toEqual(NOW);
      expect(row.lastSeenAt).toEqual(NOW);
      expect(row.columnMappings).toBeUndefined();
      expect(row.edgeKey).toBe(
        getPipelineEdgeKey({
          upstreamDataAssetId: row.upstreamDataAssetId
            ? row.upstreamDataAssetId.toString()
            : null,
          downstreamDataAssetId: row.downstreamDataAssetId!.toString(),
          pipelineId: PIPELINE_ID,
        }),
      );
    }

    expect(lineageUpdates).toEqual([]);
    expect(lineageWrittenAlone).toEqual([]);
    expect(errorSpy).not.toHaveBeenCalled();
  });

  test("kept from an upload an hour ago is moved on, in one statement a read; kept from one within the hour is left", async () => {
    const shop: DbtProject = project(300);
    const expected: Array<string> = edgesKeptOneByOne(shop);
    const hourAgo: Date = new Date(
      NOW.getTime() - PIPELINE_EDGE_SEEN_PRECISION_IN_SECONDS * 1000,
    );
    const minutesAgo: Date = new Date(NOW.getTime() - 10 * 60 * 1000);
    const stale: Array<string> = [];

    expected.forEach((key: string, index: number) => {
      const row: DataAssetLineage = new DataAssetLineage();
      row._id = `12296000-0000-4000-a000-${String(index).padStart(12, "0")}`;
      row.edgeKey = key;
      row.lastSeenAt = index % 2 === 0 ? hourAgo : minutesAgo;
      kept.set(key, row);

      if (index % 2 === 0) {
        stale.push(row._id);
      }
    });

    await upload(shop);

    // Its 1,194 edges in two reads, the 597 last seen an hour ago in an UPDATE each.
    expect(expected).toHaveLength(1194);
    expect(lineageReads).toHaveLength(2);
    expect(inserts).toEqual([]);
    expect(created).toEqual([]);
    expect(
      lineageUpdates.map((rows: Array<RowWrite>): number => {
        return rows.length;
      }),
    ).toEqual([500, 97]);
    expect(
      lineageUpdates.flat().map((write: RowWrite): string => {
        return write.id;
      }),
    ).toEqual(stale);

    for (const write of lineageUpdates.flat()) {
      expect(write.data).toEqual({ lastSeenAt: NOW });
    }

    expect(lineageWrittenAlone).toEqual([]);
  });

  test("past MAX_DBT_LINEAGE_EDGES keeps no more edges, as before; its 2,700 nodes in 3 statements", async () => {
    const shop: DbtProject = project(2700);
    const expected: Array<string> = edgesKeptOneByOne(shop);

    expect(expected).toHaveLength(MAX_DBT_LINEAGE_EDGES);

    await upload(shop);

    expect(edgeKeysOf(created)).toEqual(expected);
    expect(lineageReads).toHaveLength(
      MAX_DBT_LINEAGE_EDGES / DBT_LINEAGE_EDGES_PER_UPSERT,
    );
    expect(inserts).toHaveLength(
      MAX_DBT_LINEAGE_EDGES / LINEAGE_EDGES_PER_INSERT,
    );
    // Every table is still written its node.
    expect(
      nodeStatements.map((rows: Array<RowWrite>): number => {
        return rows.length;
      }),
    ).toEqual([1000, 1000, 700]);
    expect(tablesWritten()).toEqual(tablesOneByOne(shop).tables);
  });

  test("a thousand edges that cannot be read back are said, with their tables, and the rest are kept", async () => {
    const shop: DbtProject = project(1000);
    const expected: Array<KeptEdge> = edgesOneByOne(shop);
    const lost: Array<KeptEdge> = expected.slice(
      DBT_LINEAGE_EDGES_PER_UPSERT,
      2 * DBT_LINEAGE_EDGES_PER_UPSERT,
    );

    failingReads.add(2);

    await upload(shop);

    expect(edgeKeysOf(created)).toEqual(
      [
        ...expected.slice(0, DBT_LINEAGE_EDGES_PER_UPSERT),
        ...expected.slice(2 * DBT_LINEAGE_EDGES_PER_UPSERT),
      ].map((edge: KeptEdge): string => {
        return edge.key;
      }),
    );

    const said: string = errorSpy.mock.calls
      .map((call: Array<unknown>): string => {
        return String(call[0]);
      })
      .join("\n");
    const tables: Set<string> = new Set(
      lost.map((edge: KeptEdge): string => {
        return edge.table;
      }),
    );

    expect(said).toContain(
      `could not record the lineage of ${tables.size} dbt node(s) of project ${PROJECT_ID.toString()}, among them ${lost[0]!.table}`,
    );
    expect(said).toContain("the connection was reset");
  });

  test("a statement of nodes that fails is written again a table at a time: only the table that cannot be written is not, it is said, and it keeps none of its edges, as before", async () => {
    const shop: DbtProject = project(50);

    failingNodes.add(assetIdOf(7));

    await upload(shop);

    // The statement of all 50 failed; each was then written alone.
    expect(nodeStatements).toHaveLength(1);
    expect(nodeStatements[0]).toHaveLength(50);
    expect(nodesWrittenAlone).toHaveLength(50);
    expect(nodesWrittenAlone).toEqual(nodeStatements[0]);

    const oneByOne: ReturnType<typeof tablesOneByOne> = tablesOneByOne({
      ...shop,
      failing: failingNodes,
    });

    expect(tablesWritten()).toEqual(oneByOne.tables);
    expect(tablesWritten().has(assetIdOf(7))).toBe(false);

    // Its node is said, as it was, and no other.
    expect(nodesSaid()).toEqual(["model.shop.m7"]);
    expect(oneByOne.said).toEqual(["model.shop.m7"]);
    expect(
      errorSpy.mock.calls.some((call: Array<unknown>): boolean => {
        return (
          call[0] instanceof Error && call[0].message === "the row is locked"
        );
      }),
    ).toBe(true);

    expect(edgeKeysOf(created)).toEqual(
      edgesKeptOneByOne({ ...shop, skipped: new Set(["model.shop.m7"]) }),
    );
  });

  test("each table ends with the node and the description one write at a time gave it: a person's description stands, and of two nodes matched to one table, the later's node and only the first's description", async () => {
    /*
     * 2,500 models; a source over m1500 matched right after it, and sources
     * over m0 to m9 after every model. Every fifth table has a description
     * a person wrote; every third model and every source one of dbt's.
     */
    const sourcesOver: Array<number> = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 1500];
    const shop: DbtProject = project(2500, {
      sourcesOver,
      rightAfter: new Set([1500]),
    });
    const results: Map<string, DbtNodeResult> = new Map();

    for (let index: number = 0; index < 2500; index += 7) {
      results.set(`model.shop.m${index}`, {
        uniqueId: `model.shop.m${index}`,
        status:
          index % 2 === 0 ? DbtResultStatus.Success : DbtResultStatus.Error,
        executionTimeInSeconds: index / 10,
        completedAt: new Date(NOW.getTime() - index * 1000),
        message: index % 2 === 0 ? null : `Model m${index} failed.`,
        failures: null,
      });
    }

    for (let index: number = 0; index < 2500; index += 5) {
      personDescribed.add(assetIdOf(index));
    }

    expect(shop.matched.size).toBe(2500 + sourcesOver.length);

    await upload({ ...shop, results });

    /*
     * A statement holds a table once: m0-m999; m1000-m1500, as the source
     * over m1500 is m1500's table; that source and m1501-m2499; then the
     * ten sources over m0-m9.
     */
    expect(
      nodeStatements.map((rows: Array<RowWrite>): number => {
        return rows.length;
      }),
    ).toEqual([1000, 501, 1000, 10]);

    for (const rows of nodeStatements) {
      expect(
        new Set(
          rows.map((row: RowWrite): string => {
            return row.id;
          }),
        ).size,
      ).toBe(rows.length);
    }

    expect(nodesWrittenAlone).toEqual([]);

    const oneByOne: ReturnType<typeof tablesOneByOne> = tablesOneByOne({
      ...shop,
      results,
    });
    const written: Map<string, JSONObject> = tablesWritten();

    expect(written).toEqual(oneByOne.tables);

    // The cases this holds, each at least once.
    const m1500: JSONObject = written.get(assetIdOf(1500))!;
    expect((m1500["dbtNode"] as JSONObject)["uniqueId"]).toBe(
      "source.shop.public.m1500",
    );
    // m1500 is a fifth: a person's description, never dbt's.
    expect(m1500["description"]).toBeUndefined();
    // m3: dbt's model description, not the source's after it.
    expect(written.get(assetIdOf(3))!["description"]).toBe(
      "Model 3, as dbt describes it.",
    );
    expect(
      (written.get(assetIdOf(3))!["dbtNode"] as JSONObject)["uniqueId"],
    ).toBe("source.shop.public.m3");
    // m1: no description of dbt's model, and not the source's either.
    expect(written.get(assetIdOf(1))!["description"]).toBeUndefined();
    // m14: no source over it, and a run result of its own.
    expect(
      (written.get(assetIdOf(14))!["dbtNode"] as JSONObject)["lastRun"],
    ).toEqual({
      status: "success",
      completedAt: new Date(NOW.getTime() - 14 * 1000).toISOString(),
      executionTimeInSeconds: 1.4,
      message: null,
    });
    expect(written.size).toBe(2500);

    // The edges are the models' alone, as before: a source writes none.
    expect(edgeKeysOf(created)).toEqual(edgesKeptOneByOne(shop));
    expect(errorSpy).not.toHaveBeenCalled();
  });

  test("an edge another event kept first refuses its INSERT: that INSERT's edges are created one at a time, and only that one is not, as before", async () => {
    const shop: DbtProject = project(300);
    const expected: Array<string> = edgesKeptOneByOne(shop);
    const refused: string = expected[600]!;

    refusedEdges.add(refused);

    await upload(shop);

    /*
     * 1,194 edges: the first read's thousand in INSERTs of 500 - the second
     * refused - and the second read's 194 in one.
     */
    expect(
      inserts.map((keys: Array<string>): number => {
        return keys.length;
      }),
    ).toEqual([500, 500, 194]);
    expect(createdAlone).toEqual(expected.slice(500, 1000));
    expect(edgeKeysOf(created)).toEqual(
      expected.filter((key: string): boolean => {
        return key !== refused;
      }),
    );

    // Said as it was said, and nothing more.
    const notCreated: Array<string> = debugSpy.mock.calls
      .map((call: Array<unknown>): string => {
        return String(call[0]);
      })
      .filter((message: string): boolean => {
        return message.includes("was not created");
      });

    expect(notCreated).toEqual([
      `Data Observability: lineage edge ${refused} was not created: duplicate key value violates unique constraint "IDX_DataAssetLineage_projectId_edgeKey"`,
    ]);
    expect(errorSpy).not.toHaveBeenCalled();
  });

  test("an upload that matched nothing reads and writes nothing", async () => {
    await upload({ manifest: project(3).manifest, matched: new Map() });

    expect(lineageReads).toEqual([]);
    expect(inserts).toEqual([]);
    expect(created).toEqual([]);
    expect(nodeStatements).toEqual([]);
    expect(nodesWrittenAlone).toEqual([]);
  });
});

describe("a run's lineage, kept through upsertLineageEdges", () => {
  function keyOf(edge: LineageEdgeToKeep): string {
    return getPipelineEdgeKey({ ...edge, pipelineId: PIPELINE_ID });
  }

  function keep(
    edge: LineageEdgeToKeep,
    index: number,
    lastSeenAt: Date,
    columnMappings?: Array<DataColumnMapping>,
  ): DataAssetLineage {
    const row: DataAssetLineage = new DataAssetLineage();
    row._id = `12296000-0000-4000-b000-${String(index).padStart(12, "0")}`;
    row.edgeKey = keyOf(edge);
    row.lastSeenAt = lastSeenAt;

    if (columnMappings) {
      row.columnMappings = columnMappings as never;
    }

    kept.set(row.edgeKey, row);
    return row;
  }

  const minutesAgo: Date = new Date(NOW.getTime() - 10 * 60 * 1000);
  const hourAgo: Date = new Date(
    NOW.getTime() - PIPELINE_EDGE_SEEN_PRECISION_IN_SECONDS * 1000,
  );

  test("moves on, in one statement, a kept edge with columns new to it - within the hour - and one last seen an hour ago; leaves one within the hour with nothing new; creates a new one with its columns", async () => {
    const withNewColumns: LineageEdgeToKeep = {
      upstreamDataAssetId: assetIdOf(1),
      downstreamDataAssetId: assetIdOf(9),
      columnMappings: [{ upstreamColumn: "id", downstreamColumn: "order_id" }],
    };
    const anHourOld: LineageEdgeToKeep = {
      upstreamDataAssetId: assetIdOf(2),
      downstreamDataAssetId: assetIdOf(9),
    };
    const seenJustNow: LineageEdgeToKeep = {
      upstreamDataAssetId: null,
      downstreamDataAssetId: assetIdOf(9),
      columnMappings: [{ upstreamColumn: "a", downstreamColumn: "b" }],
    };
    const brandNew: LineageEdgeToKeep = {
      upstreamDataAssetId: assetIdOf(3),
      downstreamDataAssetId: assetIdOf(9),
      columnMappings: [
        { upstreamColumn: "z", downstreamColumn: "total" },
        { upstreamColumn: "z", downstreamColumn: "total" },
        { upstreamColumn: "y", downstreamColumn: "total" },
      ],
    };
    const keptColumns: Array<DataColumnMapping> = [
      { upstreamColumn: "total", downstreamColumn: "amount" },
    ];

    const first: DataAssetLineage = keep(
      withNewColumns,
      1,
      minutesAgo,
      keptColumns,
    );
    const second: DataAssetLineage = keep(anHourOld, 2, hourAgo);
    keep(seenJustNow, 3, minutesAgo, [
      { upstreamColumn: "a", downstreamColumn: "b" },
    ]);

    await OpenLineageIngest.upsertLineageEdges({
      projectId: PROJECT_ID,
      pipelineId: PIPELINE_ID,
      edges: [withNewColumns, anHourOld, seenJustNow, brandNew],
      at: NOW,
    });

    expect(lineageReads).toEqual([
      [
        keyOf(withNewColumns),
        keyOf(anHourOld),
        keyOf(seenJustNow),
        keyOf(brandNew),
      ],
    ]);
    expect(lineageUpdates).toEqual([
      [
        {
          id: first._id!,
          data: {
            lastSeenAt: NOW,
            columnMappings: mergeColumnMappings(
              keptColumns,
              withNewColumns.columnMappings,
            ),
          } as unknown as JSONObject,
        },
        { id: second._id!, data: { lastSeenAt: NOW } as unknown as JSONObject },
      ],
    ]);
    expect(lineageWrittenAlone).toEqual([]);

    expect(inserts).toEqual([[keyOf(brandNew)]]);

    const row: DataAssetLineage = created[0]!;

    expect(row.upstreamDataAssetId!.toString()).toBe(assetIdOf(3));
    expect(row.downstreamDataAssetId!.toString()).toBe(assetIdOf(9));
    expect(row.columnMappings).toEqual(
      mergeColumnMappings(brandNew.columnMappings, []),
    );
    // One of each, in their stable order.
    expect(row.columnMappings).toEqual([
      { upstreamColumn: "y", downstreamColumn: "total" },
      { upstreamColumn: "z", downstreamColumn: "total" },
    ]);
  });

  test("a pipeline-writes edge new to it has no upstream, and an edge the run names twice is kept once", async () => {
    const writes: LineageEdgeToKeep = {
      upstreamDataAssetId: null,
      downstreamDataAssetId: assetIdOf(5),
    };

    await OpenLineageIngest.upsertLineageEdges({
      projectId: PROJECT_ID,
      pipelineId: PIPELINE_ID,
      edges: [writes, { ...writes }],
      at: NOW,
    });

    expect(lineageReads).toEqual([[keyOf(writes)]]);
    expect(inserts).toEqual([[keyOf(writes)]]);
    expect(created[0]!.upstreamDataAssetId).toBeUndefined();
    expect(created[0]!.edgeKey).toBe(`writes:${assetIdOf(5)}:${PIPELINE_ID}`);
  });

  test("a write moving kept edges on that fails is thrown, as it was - the new edges created first", async () => {
    const old: LineageEdgeToKeep = {
      upstreamDataAssetId: assetIdOf(1),
      downstreamDataAssetId: assetIdOf(2),
    };
    const fresh: LineageEdgeToKeep = {
      upstreamDataAssetId: assetIdOf(3),
      downstreamDataAssetId: assetIdOf(2),
    };

    keep(old, 1, hourAgo);
    failingLineageUpdates = true;

    await expect(
      OpenLineageIngest.upsertLineageEdges({
        projectId: PROJECT_ID,
        pipelineId: PIPELINE_ID,
        edges: [old, fresh],
        at: NOW,
      }),
    ).rejects.toThrow("canceling statement due to statement timeout");

    expect(edgeKeysOf(created)).toEqual([keyOf(fresh)]);
    expect(lineageUpdates).toHaveLength(1);
  });

  test("no edges: nothing read, nothing written", async () => {
    await OpenLineageIngest.upsertLineageEdges({
      projectId: PROJECT_ID,
      pipelineId: PIPELINE_ID,
      edges: [],
      at: NOW,
    });

    expect(lineageReads).toEqual([]);
    expect(inserts).toEqual([]);
    expect(lineageUpdates).toEqual([]);
  });
});

describe("a lineage edge created in an INSERT of many", () => {
  /*
   * createMany prepares each row as create() does - its tenant, its
   * defaults, its required columns, encryption, hashing, sanitizing - and
   * skips what a create runs around that. For an edge none of it applies:
   * its table keeps no audit log, posts no workflow trigger or realtime
   * event, is no rule's and no telemetry configuration's, and its service
   * holds a server write to no project check (checksServerWrites) and has
   * no hooks of its own. So the row an INSERT of many creates is the row
   * create() created.
   */
  test("its table runs nothing a create runs around the row", () => {
    const edge: DataAssetLineage = new DataAssetLineage();

    expect(edge.enableAuditLogOn).toBeFalsy();
    expect(edge.enableWorkflowOn).toBeFalsy();
    expect(edge.enableRealtimeEventsOn).toBeFalsy();
    expect(
      RULE_SET_MODELS.map((model: { new (): unknown }): string => {
        return (new model() as DataAssetLineage).tableName || "";
      }),
    ).not.toContain("DataAssetLineage");
    expect(TelemetryConfigVersions.getKindOfTable("DataAssetLineage")).toBe(
      null,
    );

    const service: Record<string, unknown> =
      DataAssetLineageService as unknown as Record<string, unknown>;
    const prototype: Record<string, unknown> = Object.getPrototypeOf(
      DataAssetLineageService,
    ) as Record<string, unknown>;

    expect((service["checksServerWrites"] as () => boolean).call(service)).toBe(
      false,
    );

    // Its own hooks: none but the project check it inherits.
    const hook: RegExp = /^on[A-Z]/;

    expect(
      Object.getOwnPropertyNames(prototype).filter((name: string): boolean => {
        return hook.test(name);
      }),
    ).toEqual([]);
  });
});
