import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import Redis from "../../../../Server/Infrastructure/Redis";
import AuditLogService from "../../../../Server/Services/AuditLogService";
import DataAlertService from "../../../../Server/Services/DataAlertService";
import DataAssetFeedService from "../../../../Server/Services/DataAssetFeedService";
import DataAssetService from "../../../../Server/Services/DataAssetService";
import DataStoreService from "../../../../Server/Services/DataStoreService";
import DataWarehouseJobService from "../../../../Server/Services/DataWarehouseJobService";
import DataObservabilityStoreSettings from "../../../../Server/Utils/DataObservability/DataObservabilityStoreSettings";
import {
  readDbtManifest,
  readDbtRunResults,
} from "../../../../Server/Utils/DataObservability/DbtArtifacts";
import DbtIngest, {
  DbtIngestSummary,
} from "../../../../Server/Utils/DataObservability/DbtIngest";
import {
  OpenLineageRunEvent,
  OpenLineageRunState,
} from "../../../../Server/Utils/DataObservability/OpenLineageEvent";
import OpenLineageIngest from "../../../../Server/Utils/DataObservability/OpenLineageIngest";
import ProjectCatalogs, {
  ProjectCatalogCache,
} from "../../../../Server/Utils/DataObservability/ProjectCatalogCache";
import SyncWebhookIngest from "../../../../Server/Utils/DataObservability/SyncWebhooks";
import { CollectedTable } from "../../../../Server/Utils/DataObservability/TableHealthCollector";
import TableHealthIngest from "../../../../Server/Utils/DataObservability/TableHealthIngest";
import { UsageAsset } from "../../../../Server/Utils/DataObservability/TableUsageMatching";
import WatchedTableLimit from "../../../../Server/Utils/DataObservability/WatchedTableLimit";
import MonitorMetricUtil from "../../../../Server/Utils/Monitor/MonitorMetricUtil";
import DataAsset from "../../../../Models/DatabaseModels/DataAsset";
import DataPipeline from "../../../../Models/DatabaseModels/DataPipeline";
import DataStore from "../../../../Models/DatabaseModels/DataStore";
import DataAssetKind from "../../../../Types/DataObservability/DataAssetKind";
import { DataStoreKind } from "../../../../Types/DataSecurity/DataStoreKind";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * TableHealthIngest's steps these cases stand in for, as it declares them:
 * private, and jest.spyOn names public methods only.
 */
interface TableHealthIngestSteps {
  writeMetricRows: (typeof TableHealthIngest)["writeMetricRows"];
  writeNewPersonalDataColumns: (typeof TableHealthIngest)["writeNewPersonalDataColumns"];
  updateAsset: (typeof TableHealthIngest)["updateAsset"];
  createAsset: (typeof TableHealthIngest)["createAsset"];
}

/*
 * HOW OFTEN A PROJECT'S CATALOG IS READ (#12282).
 *
 * OpenLineage's HTTP transport posts each run event on its own, and each
 * event read the project's stores and up to 50,000 tables from Postgres to
 * be matched against; a Fivetran sync's end did the same, and a dbt upload
 * read them twice. The events of a project now share one read for a minute
 * and are matched as before; a dbt upload reads once; a collection that
 * finds a table, loses one or finds one back is matched by the very next
 * event, as is a store taken out of Data Observability or deleted; and
 * without Redis each event reads, as before. Postgres here is a list each
 * read counts.
 */

jest.mock("../../../../Server/Utils/Logger");

// A lineage edge an event keeps, as upsertLineageEdges takes it.
interface KeptEdge {
  upstreamDataAssetId: string | null;
  downstreamDataAssetId: string;
}

const NOW: Date = new Date("2026-11-03T12:00:00.000Z");
const PROJECT_ID: ObjectID = ObjectID.generate();
const STORE_ID: ObjectID = ObjectID.generate();
const PIPELINE_ID: ObjectID = ObjectID.generate();

let redis: Map<string, string>;
let now: number;
// The watched tables Postgres holds.
let tables: Array<DataAsset>;
let storeReads: number;
let tableReads: number;
// What each run that was recorded wrote, by table id.
let runOutputs: Array<Array<string>>;
let edges: Array<KeptEdge>;

function watchedTable(schemaName: string, name: string): DataAsset {
  const asset: DataAsset = new DataAsset();
  asset._id = ObjectID.generate().toString();
  asset.projectId = PROJECT_ID;
  asset.dataStoreId = STORE_ID;
  asset.schemaName = schemaName;
  asset.name = name;
  asset.assetKey = `${schemaName}.${name}`;
  asset.isDropped = false;
  asset.columns = [] as never;

  return asset;
}

function idOf(name: string): string {
  const asset: DataAsset | undefined = tables.find((table: DataAsset) => {
    return table.name === name;
  });

  return asset!.id!.toString();
}

function watchedStore(): DataStore {
  const store: DataStore = new DataStore();
  store._id = STORE_ID.toString();
  store.projectId = PROJECT_ID;
  store.name = "Orders";
  store.kind = DataStoreKind.PostgreSql;
  store.tableHealthTarget = {
    databaseName: "orders",
    host: "orders-db",
    port: 5432,
  };

  return store;
}

// An Airflow task's run that reads raw_orders and writes `writes`.
function runEvent(index: number, writes: string): OpenLineageRunEvent {
  return {
    eventType: OpenLineageRunState.Complete,
    eventTime: new Date(NOW.getTime() + index),
    runId: `run-${index}`,
    jobNamespace: "airflow",
    jobName: "load_orders",
    errorMessage: null,
    scheduledAt: null,
    inputs: [
      {
        namespace: "postgres://orders-db:5432",
        name: "orders.public.raw_orders",
      },
    ],
    outputs: [
      {
        namespace: "postgres://orders-db:5432",
        name: `orders.public.${writes}`,
      },
    ],
  };
}

async function post(index: number, writes: string = "orders"): Promise<number> {
  return await OpenLineageIngest.ingest({
    projectId: PROJECT_ID,
    events: [runEvent(index, writes)],
    now: NOW,
  });
}

function collectedTable(
  schema: string,
  name: string,
  rowCount: number,
): CollectedTable {
  return {
    schema,
    name,
    kind: DataAssetKind.Table,
    rowCount,
    sizeInBytes: 1,
    columns: [],
  } as unknown as CollectedTable;
}

// A collection of the store that saw `collected`, as its probe sends it.
async function collect(data: {
  collected: Array<CollectedTable>;
  isComplete: boolean;
}): Promise<{ created: number; dropped: number; restored: number }> {
  return await TableHealthIngest.recordSnapshot({
    store: {
      id: STORE_ID,
      projectId: PROJECT_ID,
      name: "Orders",
      kind: DataStoreKind.PostgreSql,
    } as never,
    snapshot: {
      engine: "postgres",
      collectedAt: NOW.toISOString(),
      isComplete: data.isComplete,
      warnings: [],
      tables: data.collected,
    } as never,
  });
}

beforeEach(() => {
  redis = new Map<string, string>();
  now = 1_000_000;
  tables = [
    watchedTable("public", "raw_orders"),
    watchedTable("public", "orders"),
    watchedTable("salesforce", "account"),
    watchedTable("salesforce", "opportunity"),
  ];
  storeReads = 0;
  tableReads = 0;
  runOutputs = [];
  edges = [];
  ProjectCatalogs.clear();

  jest.spyOn(Date, "now").mockImplementation(() => {
    return now;
  });

  jest.spyOn(Redis, "isConnected").mockReturnValue(true);

  jest
    .spyOn(GlobalCache, "getString")
    .mockImplementation(async (namespace: string, key: string) => {
      return redis.get(`${namespace}-${key}`) ?? null;
    });

  jest
    .spyOn(GlobalCache, "setString")
    .mockImplementation(
      async (namespace: string, key: string, value: string) => {
        redis.set(`${namespace}-${key}`, value);
      },
    );

  // Postgres: the project's stores, and its tables that are not dropped.
  jest.spyOn(DataStoreService, "findBy").mockImplementation((async () => {
    storeReads++;

    return [watchedStore()];
  }) as never);

  jest.spyOn(DataAssetService, "findBy").mockImplementation((async () => {
    tableReads++;

    return tables.filter((table: DataAsset) => {
      return !table.isDropped;
    });
  }) as never);

  jest.spyOn(MonitorMetricUtil, "getRetentionDays").mockResolvedValue(30);

  // What an event records, as it records it.
  const pipeline: DataPipeline = new DataPipeline();
  pipeline._id = PIPELINE_ID.toString();

  jest.spyOn(OpenLineageIngest, "upsertPipeline").mockResolvedValue(pipeline);
  // recordRun is private, and jest.spyOn names public methods only.
  jest
    .spyOn(
      OpenLineageIngest as unknown as {
        recordRun: (typeof OpenLineageIngest)["recordRun"];
      },
      "recordRun",
    )
    .mockImplementation((async (input: {
      outputAssets: Array<UsageAsset>;
    }): Promise<void> => {
      runOutputs.push(
        input.outputAssets.map((asset: UsageAsset): string => {
          return asset.dataAssetId;
        }),
      );
    }) as never);
  jest
    .spyOn(OpenLineageIngest, "upsertLineageEdges")
    .mockImplementation(
      async (input: { edges: Array<KeptEdge> }): Promise<void> => {
        edges.push(...input.edges);
      },
    );
  jest.spyOn(OpenLineageIngest, "writeMetricRows").mockResolvedValue(undefined);
});

afterEach(() => {
  jest.restoreAllMocks();
  ProjectCatalogs.clear();
});

describe("an OpenLineage event's catalog", () => {
  test("100 events posted one by one read the project's stores and tables once, and each is matched as when it read its own", async () => {
    for (let index: number = 0; index < 100; index++) {
      expect(await post(index)).toBe(1);
      // Fifty seconds in all.
      now += 500;
    }

    expect(storeReads).toBe(1);
    expect(tableReads).toBe(1);
    // Each run wrote orders, and read raw_orders into it.
    expect(runOutputs).toEqual(
      Array.from({ length: 100 }, () => {
        return [idOf("orders")];
      }),
    );
    expect(
      edges.filter((edge: KeptEdge) => {
        return (
          edge.upstreamDataAssetId === idOf("raw_orders") &&
          edge.downstreamDataAssetId === idOf("orders")
        );
      }),
    ).toHaveLength(100);
  });

  test("events posted together share one read", async () => {
    const accepted: Array<number> = await Promise.all(
      Array.from({ length: 50 }, (_: unknown, index: number) => {
        return post(index);
      }),
    );

    expect(accepted).toEqual(Array(50).fill(1));
    expect(storeReads).toBe(1);
    expect(tableReads).toBe(1);
  });

  test("a minute on, the catalog is read again", async () => {
    await post(0);
    now += ProjectCatalogCache.ENTRY_TTL_MS - 1;
    await post(1);
    expect(tableReads).toBe(1);

    now += 1;
    await post(2);
    expect(storeReads).toBe(2);
    expect(tableReads).toBe(2);
  });

  test("a read that fails fails its event as before, and the next event reads again", async () => {
    jest
      .spyOn(DataAssetService, "findBy")
      .mockRejectedValueOnce(new Error("Postgres timed out"));

    await expect(post(0)).rejects.toThrow("Postgres timed out");

    expect(await post(1)).toBe(1);
    expect(runOutputs).toEqual([[idOf("orders")]]);
  });

  test("without Redis, each event reads the catalog, as before", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    for (let index: number = 0; index < 5; index++) {
      await post(index);
    }

    expect(storeReads).toBe(5);
    expect(tableReads).toBe(5);
    expect(runOutputs).toHaveLength(5);
  });
});

describe("a change to the project's tables, seen by the very next event", () => {
  beforeEach(() => {
    jest.spyOn(WatchedTableLimit, "getRoomForNewTables").mockResolvedValue(100);
    jest
      .spyOn(DataStoreService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(DataAssetFeedService, "createDataAssetFeedItem")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(
        TableHealthIngest as unknown as TableHealthIngestSteps,
        "writeMetricRows",
      )
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(
        TableHealthIngest as unknown as TableHealthIngestSteps,
        "writeNewPersonalDataColumns",
      )
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(
        TableHealthIngest as unknown as TableHealthIngestSteps,
        "updateAsset",
      )
      .mockResolvedValue(undefined as never);

    // What a collection writes, Postgres holds.
    jest.spyOn(DataAssetService, "findAllBy").mockImplementation((async () => {
      return [...tables];
    }) as never);
    jest
      .spyOn(
        TableHealthIngest as unknown as TableHealthIngestSteps,
        "createAsset",
      )
      .mockImplementation((async (input: {
        table: CollectedTable;
      }): Promise<ObjectID> => {
        const asset: DataAsset = watchedTable(
          input.table.schema,
          input.table.name,
        );

        tables.push(asset);

        return asset.id!;
      }) as never);
    jest
      .spyOn(DataAssetService, "updateColumnsByIdWithoutHooks")
      .mockImplementation((async (input: {
        id: ObjectID;
        data: { isDropped?: boolean };
      }): Promise<void> => {
        for (const table of tables) {
          if (table.id!.toString() === input.id.toString()) {
            table.isDropped = input.data.isDropped === true;
          }
        }
      }) as never);
  });

  test("a table a collection finds is matched by the next event", async () => {
    await post(0, "orders_2026");
    expect(runOutputs).toEqual([[]]);

    const found: { created: number } = await collect({
      collected: [collectedTable("public", "orders_2026", 10)],
      isComplete: false,
    });

    expect(found.created).toBe(1);

    await post(1, "orders_2026");

    expect(runOutputs[1]).toEqual([idOf("orders_2026")]);
    expect(tableReads).toBe(2);
  });

  test("a table a collection finds gone is matched no more", async () => {
    await post(0);
    expect(runOutputs).toEqual([[idOf("orders")]]);

    const gone: { dropped: number } = await collect({
      collected: [
        collectedTable("public", "raw_orders", 10),
        collectedTable("salesforce", "account", 10),
        collectedTable("salesforce", "opportunity", 10),
      ],
      isComplete: true,
    });

    expect(gone.dropped).toBe(1);

    const edgesBefore: number = edges.length;

    await post(1);

    // It writes no watched table: no run output, no lineage.
    expect(runOutputs[1]).toEqual([]);
    expect(edges.slice(edgesBefore)).toEqual([]);
    expect(tableReads).toBe(2);
  });

  test("a collection that only finds new numbers keeps the catalog", async () => {
    await post(0);

    const counted: { created: number; dropped: number; restored: number } =
      await collect({
        collected: [collectedTable("public", "orders", 99)],
        isComplete: false,
      });

    expect(counted).toMatchObject({ created: 0, dropped: 0, restored: 0 });

    await post(1);

    expect(tableReads).toBe(1);
    expect(runOutputs).toEqual([[idOf("orders")], [idOf("orders")]]);
  });

  test("a collection that writes a table's Dataverse entity set name has the catalog read again", async () => {
    await post(0);

    const named: { created: number; dropped: number; restored: number } =
      await collect({
        collected: [
          {
            ...collectedTable("public", "orders", 10),
            entitySetName: "orders",
          } as unknown as CollectedTable,
        ],
        isComplete: false,
      });

    expect(named).toMatchObject({ created: 0, dropped: 0, restored: 0 });

    await post(1);

    expect(tableReads).toBe(2);
  });

  test("a table written some other way is matched once the catalog has run a minute", async () => {
    await post(0, "orders_2026");

    tables.push(watchedTable("public", "orders_2026"));

    await post(1, "orders_2026");
    now += ProjectCatalogCache.ENTRY_TTL_MS;
    await post(2, "orders_2026");

    expect(runOutputs).toEqual([[], [], [idOf("orders_2026")]]);
  });

  test("a store taken out of Data Observability is matched no more", async () => {
    await post(0);

    jest
      .spyOn(DataStoreService, "findOneBy")
      .mockResolvedValue(watchedStore() as never);
    jest.spyOn(DataAssetService, "deleteBy").mockImplementation((async () => {
      tables = [];

      return 4;
    }) as never);
    jest.spyOn(DataAlertService, "deleteBy").mockResolvedValue(0 as never);
    jest
      .spyOn(DataWarehouseJobService, "deleteBy")
      .mockResolvedValue(0 as never);
    jest
      .spyOn(AuditLogService, "recordUpdate")
      .mockResolvedValue(undefined as never);

    await DataObservabilityStoreSettings.remove({
      projectId: PROJECT_ID,
      dataStoreId: STORE_ID,
      props: { isRoot: true },
    });

    await post(1);

    expect(tableReads).toBe(2);
    expect(runOutputs[1]).toEqual([]);
  });

  test("a store taken out whose tables' delete failed is read again all the same", async () => {
    await post(0);

    jest
      .spyOn(DataStoreService, "findOneBy")
      .mockResolvedValue(watchedStore() as never);
    jest
      .spyOn(DataAssetService, "deleteBy")
      .mockRejectedValue(new Error("Postgres timed out") as never);

    await expect(
      DataObservabilityStoreSettings.remove({
        projectId: PROJECT_ID,
        dataStoreId: STORE_ID,
        props: { isRoot: true },
      }),
    ).rejects.toThrow("Postgres timed out");

    await post(1);

    expect(tableReads).toBe(2);
  });

  test("a deleted store is matched no more; a store a delete left is no change", async () => {
    await post(0);

    const deleted: DataStore = watchedStore();
    const onDeleteSuccess: (
      onDelete: unknown,
      deletedIds: Array<ObjectID>,
    ) => Promise<unknown> = (
      DataStoreService as unknown as {
        onDeleteSuccess: (
          onDelete: unknown,
          deletedIds: Array<ObjectID>,
        ) => Promise<unknown>;
      }
    ).onDeleteSuccess.bind(DataStoreService);

    // The delete took nothing: the catalog stands.
    await onDeleteSuccess(
      { deleteBy: {}, carryForward: { stores: [deleted], openIssues: [] } },
      [],
    );
    await post(1);
    expect(tableReads).toBe(1);

    tables = [];
    await onDeleteSuccess(
      { deleteBy: {}, carryForward: { stores: [deleted], openIssues: [] } },
      [STORE_ID],
    );
    await post(2);

    expect(tableReads).toBe(2);
    expect(runOutputs[2]).toEqual([]);
  });
});

describe("a sync webhook's and a dbt upload's catalog", () => {
  function fivetranSyncEnd(index: number): JSONObject {
    return {
      event: "sync_end",
      created: "2026-11-03T11:58:00.000Z",
      connector_type: "salesforce",
      connector_id: "mystified_presiding",
      connector_name: "salesforce",
      sync_id: `5D3B8F2A-1C4E-4B6A-9F0D-${String(index).padStart(12, "0")}`,
      destination_group_id: "deck_enjoy",
      data: { status: "SUCCESSFUL" },
    };
  }

  test("20 Fivetran sync ends read the catalog once, and each writes its schema's tables", async () => {
    for (let index: number = 0; index < 20; index++) {
      expect(
        await SyncWebhookIngest.ingestFivetran({
          projectId: PROJECT_ID,
          body: fivetranSyncEnd(index),
          now: NOW,
        }),
      ).toBe(1);
      now += 1000;
    }

    expect(storeReads).toBe(1);
    expect(tableReads).toBe(1);
    expect(runOutputs).toEqual(
      Array.from({ length: 20 }, () => {
        return [idOf("account"), idOf("opportunity")];
      }),
    );
  });

  test("a Fivetran sync's start reads no catalog", async () => {
    await SyncWebhookIngest.ingestFivetran({
      projectId: PROJECT_ID,
      body: { ...fivetranSyncEnd(0), event: "sync_start" },
      now: NOW,
    });

    expect(tableReads).toBe(0);
  });

  test("a dbt upload reads the catalog once, for its tables and its run alike", async () => {
    // DbtIngest's steps are private, and jest.spyOn names public methods only.
    jest
      .spyOn(
        DbtIngest as unknown as {
          recordTables: (typeof DbtIngest)["recordTables"];
        },
        "recordTables",
      )
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(
        DbtIngest as unknown as {
          recordTests: (typeof DbtIngest)["recordTests"];
        },
        "recordTests",
      )
      .mockResolvedValue({ matched: 0, results: 0 } as never);

    const summary: DbtIngestSummary = await DbtIngest.ingest({
      projectId: PROJECT_ID,
      manifest: readDbtManifest({
        metadata: { project_name: "shop", adapter_type: "postgres" },
        nodes: {
          "model.shop.orders": {
            unique_id: "model.shop.orders",
            resource_type: "model",
            name: "orders",
            database: "orders",
            schema: "public",
            package_name: "shop",
          },
        },
        sources: {},
      }),
      runResults: readDbtRunResults(
        {
          metadata: {
            generated_at: "2026-11-03T11:00:00Z",
            invocation_id: "01890a5d-ac96-774b-b8e4-2b2c3b3f4c5d",
          },
          elapsed_time: 12,
          args: { which: "run" },
          results: [
            {
              unique_id: "model.shop.orders",
              status: "success",
              execution_time: 4.5,
            },
          ],
        },
        NOW,
      ),
      projectName: null,
      now: NOW,
    });

    expect(summary.matchedTables).toBe(1);
    expect(summary.run).not.toBe(null);
    expect(storeReads).toBe(1);
    expect(tableReads).toBe(1);
  });
});
