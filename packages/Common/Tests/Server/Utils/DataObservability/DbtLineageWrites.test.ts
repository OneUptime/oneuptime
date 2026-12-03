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
  readDbtManifest,
} from "../../../../Server/Utils/DataObservability/DbtArtifacts";
import DbtIngest, {
  DBT_LINEAGE_EDGES_PER_UPSERT,
  MAX_DBT_LINEAGE_EDGES,
} from "../../../../Server/Utils/DataObservability/DbtIngest";
import {
  getPipelineEdgeKey,
  PIPELINE_EDGE_SEEN_PRECISION_IN_SECONDS,
} from "../../../../Server/Utils/DataObservability/OpenLineageIngest";
import { UsageAsset } from "../../../../Server/Utils/DataObservability/TableUsageMatching";
import logger from "../../../../Server/Utils/Logger";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";

/*
 * A DBT UPLOAD'S LINEAGE IS KEPT A THOUSAND EDGES AT A TIME (#12296).
 *
 * Every table an upload matched is written its dbt node, and every model
 * its edges: the pipeline writing it, and each matched table it is built
 * from. Each edge was kept on its own, a query to read it back and one to
 * write it, so a project of 1,000 models built from 3,000 tables cost
 * thousands of round trips on every dbt run, all while its upload waited.
 * The upload's edges are now read back DBT_LINEAGE_EDGES_PER_UPSERT at a
 * time, and kept as they were: the same edges, created, moved on or left
 * as each was before.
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
  results: Map<string, unknown>;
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

/*
 * A project of `models` models, each built from the three before it and
 * from a source no store of OneUptime's holds - and the tables OneUptime
 * matched, every model.
 */
function project(models: number): {
  manifest: DbtManifest;
  matched: Map<string, UsageAsset>;
} {
  const nodes: JSONObject = {};
  const matched: Map<string, UsageAsset> = new Map();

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
    };

    matched.set(uniqueId, {
      dataAssetId: assetIdOf(index),
      dataStoreId: STORE_ID,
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
    if (data.skipped?.has(uniqueId)) {
      continue;
    }

    const upstreams: Array<string | null> = [null];

    for (const dependency of data.manifest.tables.get(uniqueId)!.dependsOn) {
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

let lineageReads: Array<Array<string>>;
let created: Array<DataAssetLineage>;
let movedOn: Array<{ id: string; data: JSONObject }>;
let kept: Map<string, DataAssetLineage>;
let nodeWrites: number;
let failingNodes: Set<string>;
let failingReads: Set<number>;
let errorSpy: SpyInstance<typeof logger.error>;

function pipeline(): DataPipeline {
  const row: DataPipeline = new DataPipeline();
  row._id = PIPELINE_ID.toString();
  return row;
}

async function upload(data: {
  manifest: DbtManifest;
  matched: Map<string, UsageAsset>;
}): Promise<void> {
  await recordTables({
    projectId: PROJECT_ID,
    manifest: data.manifest,
    projectName: "shop",
    matched: data.matched,
    results: new Map(),
    pipeline: pipeline(),
    now: NOW,
  });
}

beforeEach(() => {
  lineageReads = [];
  created = [];
  movedOn = [];
  kept = new Map();
  nodeWrites = 0;
  failingNodes = new Set();
  failingReads = new Set();

  errorSpy = jest.spyOn(logger, "error").mockImplementation((() => {
    return undefined;
  }) as never);

  // No table has a description a person wrote.
  jest
    .spyOn(DataAssetService, "findBy")
    .mockResolvedValue([] as Array<DataAsset> as never);
  jest
    .spyOn(DataAssetService, "updateColumnsByIdWithoutHooks")
    .mockImplementation((async (input: { id: ObjectID }): Promise<void> => {
      nodeWrites++;

      if (failingNodes.has(input.id.toString())) {
        throw new Error("the row is locked");
      }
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
    .spyOn(DataAssetLineageService, "create")
    .mockImplementation((async (input: {
      data: DataAssetLineage;
    }): Promise<DataAssetLineage> => {
      created.push(input.data);
      return input.data;
    }) as never);
  jest
    .spyOn(DataAssetLineageService, "updateColumnsByIdWithoutHooks")
    .mockImplementation((async (input: {
      id: ObjectID;
      data: JSONObject;
    }): Promise<void> => {
      movedOn.push({ id: input.id.toString(), data: input.data });
    }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

function edgeKeysOf(rows: Array<DataAssetLineage>): Array<string> {
  return rows.map((row: DataAssetLineage): string => {
    return row.edgeKey!;
  });
}

describe("a dbt upload's lineage", () => {
  test("of 1,000 models built from 3,000 tables is read back a thousand edges a query, not one", async () => {
    const shop: ReturnType<typeof project> = project(1000);
    const expected: Array<string> = edgesKeptOneByOne(shop);

    // The pipeline writing each model, and the three models before it.
    expect(expected).toHaveLength(1000 + 3 * 1000 - 6);

    await upload(shop);

    // One read per thousand edges: 4, where each edge was a read of its own.
    expect(lineageReads).toHaveLength(
      Math.ceil(expected.length / DBT_LINEAGE_EDGES_PER_UPSERT),
    );
    expect(lineageReads.flat()).toEqual(expected);

    for (const keys of lineageReads) {
      expect(keys.length).toBeLessThanOrEqual(DBT_LINEAGE_EDGES_PER_UPSERT);
    }

    // Every edge created, once, as it was created on its own.
    expect(edgeKeysOf(created)).toEqual(expected);

    for (const row of created) {
      expect(row.projectId!.toString()).toBe(PROJECT_ID.toString());
      expect(row.dataPipelineId!.toString()).toBe(PIPELINE_ID.toString());
      expect(row.firstSeenAt).toEqual(NOW);
      expect(row.lastSeenAt).toEqual(NOW);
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

    // And each table its node, as before.
    expect(nodeWrites).toBe(1000);
    expect(movedOn).toEqual([]);
    expect(errorSpy).not.toHaveBeenCalled();
  });

  test("kept from an upload an hour ago is moved on; kept from one within the hour is left", async () => {
    const shop: ReturnType<typeof project> = project(300);
    const expected: Array<string> = edgesKeptOneByOne(shop);
    const hourAgo: Date = new Date(
      NOW.getTime() - PIPELINE_EDGE_SEEN_PRECISION_IN_SECONDS * 1000,
    );
    const minutesAgo: Date = new Date(NOW.getTime() - 10 * 60 * 1000);
    const stale: Set<string> = new Set();

    expected.forEach((key: string, index: number) => {
      const row: DataAssetLineage = new DataAssetLineage();
      row._id = `12296000-0000-4000-a000-${String(index).padStart(12, "0")}`;
      row.edgeKey = key;
      row.lastSeenAt = index % 2 === 0 ? hourAgo : minutesAgo;
      kept.set(key, row);

      if (index % 2 === 0) {
        stale.add(row._id);
      }
    });

    await upload(shop);

    expect(lineageReads).toHaveLength(
      Math.ceil(expected.length / DBT_LINEAGE_EDGES_PER_UPSERT),
    );
    expect(created).toEqual([]);
    expect(
      movedOn.map((write: { id: string }) => {
        return write.id;
      }),
    ).toEqual(Array.from(stale));

    for (const write of movedOn) {
      expect(write.data).toEqual({ lastSeenAt: NOW });
    }
  });

  test("past MAX_DBT_LINEAGE_EDGES keeps no more edges, as before", async () => {
    const shop: ReturnType<typeof project> = project(2700);
    const expected: Array<string> = edgesKeptOneByOne(shop);

    expect(expected).toHaveLength(MAX_DBT_LINEAGE_EDGES);

    await upload(shop);

    expect(edgeKeysOf(created)).toEqual(expected);
    expect(lineageReads).toHaveLength(
      MAX_DBT_LINEAGE_EDGES / DBT_LINEAGE_EDGES_PER_UPSERT,
    );
    // Every table is still written its node.
    expect(nodeWrites).toBe(2700);
  });

  test("a thousand edges that cannot be read back are said, with their tables, and the rest are kept", async () => {
    const shop: ReturnType<typeof project> = project(1000);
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

  test("a table whose node cannot be written keeps none of its edges, and the others keep theirs, as before", async () => {
    const shop: ReturnType<typeof project> = project(50);

    failingNodes.add(assetIdOf(7));

    await upload(shop);

    expect(edgeKeysOf(created)).toEqual(
      edgesKeptOneByOne({ ...shop, skipped: new Set(["model.shop.m7"]) }),
    );
    // Its node is said, as it was.
    expect(
      errorSpy.mock.calls.some((call: Array<unknown>): boolean => {
        return String(call[0]).includes(
          `could not record dbt node model.shop.m7 of project ${PROJECT_ID.toString()}`,
        );
      }),
    ).toBe(true);
  });

  test("an upload that matched nothing reads no lineage", async () => {
    await upload({ manifest: project(3).manifest, matched: new Map() });

    expect(lineageReads).toEqual([]);
    expect(created).toEqual([]);
  });
});
