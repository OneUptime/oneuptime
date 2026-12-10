import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import DataAsset from "../../../../Models/DatabaseModels/DataAsset";
import DataStore from "../../../../Models/DatabaseModels/DataStore";
import DataAssetFeedService from "../../../../Server/Services/DataAssetFeedService";
import DataAssetService from "../../../../Server/Services/DataAssetService";
import DataStoreService from "../../../../Server/Services/DataStoreService";
import { buildProbeCollectWork } from "../../../../Server/Utils/DataObservability/DataObservabilityProbeClaim";
import {
  buildProbeCollectOptions,
  DataObservabilityProbeStoreWork,
  readProbeCollectWork,
  readTableHealthSnapshot,
} from "../../../../Server/Utils/DataObservability/DataObservabilityProbeCollect";
import ProjectCatalogs from "../../../../Server/Utils/DataObservability/ProjectCatalogCache";
import {
  MAX_UNWATCHED_TABLES_PER_COLLECTION,
  TableHealthSnapshot,
  UnwatchedTable,
} from "../../../../Server/Utils/DataObservability/TableHealthCollector";
import TableHealthIngest, {
  TableHealthIngestResult,
} from "../../../../Server/Utils/DataObservability/TableHealthIngest";
import CreateBy from "../../../../Server/Types/Database/CreateBy";
import { OnCreate } from "../../../../Server/Types/Database/Hooks";
import logger from "../../../../Server/Utils/Logger";
import MonitorMetricUtil from "../../../../Server/Utils/Monitor/MonitorMetricUtil";
import { DataStoreKind } from "../../../../Types/DataSecurity/DataStoreKind";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";

/*
 * TableHealthIngest's steps these cases stand in for, as it declares them:
 * private, and jest.spyOn names public methods only.
 */
interface TableHealthIngestSteps {
  writeMetricRows: (typeof TableHealthIngest)["writeMetricRows"];
  writeNewPersonalDataColumns: (typeof TableHealthIngest)["writeNewPersonalDataColumns"];
}

/*
 * THE TABLES A DATAVERSE COLLECTION NO LONGER WATCHES, AND THE ONES NAMED
 * TO WATCH, CARRIED BETWEEN A STORE AND ITS COLLECTIONS (#12552).
 *
 * A collection that watched Microsoft's own tables before, as one
 * customer's watched 334 of them, watches only the environment's core and
 * own custom tables now. The ones it watched before are still in the
 * environment, so they must not be called dropped - "is gone from contoso"
 * 334 times, and each kept as a dropped table. The snapshot says the
 * tables the environment has that it does not watch, and those the store
 * kept are forgotten with what they had, as Remove from Data Observability
 * forgets a database's tables. Held here:
 *
 *  - the ingest: forgotten, never dropped, in batches; a delete that fails
 *    never fails the collection, and calls none dropped; a snapshot that
 *    says nothing of them (another engine, an older probe) forgets nothing;
 *  - a probe's collection: the work item carries the tables named on the
 *    store, read strictly on the probe's side; the report brings the
 *    unwatched tables back, read strictly and bounded on the server's;
 *  - a store made with tables named: held to logical names, each once.
 */

const NOW: Date = new Date("2026-12-03T12:00:00.000Z");
const STORE_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);

function idOf(index: number): ObjectID {
  return new ObjectID(
    `33333333-3333-4333-8333-${String(index).padStart(12, "0")}`,
  );
}

function asset(
  index: number,
  key: string,
  isDropped: boolean = false,
): DataAsset {
  const row: DataAsset = new DataAsset();

  row.id = idOf(index);
  row.assetKey = key;
  row.isDropped = isDropped;

  return row;
}

function unwatched(...names: Array<string>): Array<UnwatchedTable> {
  return names.map((name: string): UnwatchedTable => {
    return { schema: "dbo", name };
  });
}

beforeEach(() => {
  for (const level of ["debug", "info", "warn", "error"] as const) {
    jest.spyOn(logger, level).mockImplementation((() => {
      return undefined;
    }) as never);
  }
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a collection that no longer watches tables the store kept", () => {
  interface Recorded {
    result: TableHealthIngestResult;
    // The ids each delete forgot.
    deletes: Array<Array<string>>;
    deleteQueries: Array<JSONObject>;
    dropped: Array<string>;
    feed: Array<string>;
    catalogsForgotten: number;
  }

  async function ingest(
    existing: Array<DataAsset>,
    snapshot: Partial<TableHealthSnapshot>,
    options: { failDeletes?: boolean } = {},
  ): Promise<Recorded> {
    const recorded: Omit<Recorded, "result"> = {
      deletes: [],
      deleteQueries: [],
      dropped: [],
      feed: [],
      catalogsForgotten: 0,
    };

    jest
      .spyOn(DataAssetService, "findAllBy")
      .mockResolvedValue(existing as never);
    jest.spyOn(DataAssetService, "deleteBy").mockImplementation((async (data: {
      query: JSONObject;
    }) => {
      const operator: { _objectLiteralParameters?: Record<string, unknown> } =
        data.query["_id"] as never;

      recorded.deleteQueries.push(data.query);
      recorded.deletes.push(
        Object.values(
          operator._objectLiteralParameters || {},
        )[0] as Array<string>,
      );

      if (options.failDeletes) {
        throw new Error("The database is busy.");
      }

      return 0;
    }) as never);
    jest
      .spyOn(DataAssetService, "updateColumnsByIdWithoutHooks")
      .mockImplementation((async (update: {
        id: ObjectID;
        data: JSONObject;
      }) => {
        if (update.data["isDropped"] === true) {
          recorded.dropped.push(update.id.toString());
        }
      }) as never);
    jest
      .spyOn(DataAssetFeedService, "createDataAssetFeedItem")
      .mockImplementation((async (item: { feedInfoInMarkdown: string }) => {
        recorded.feed.push(item.feedInfoInMarkdown);
      }) as never);
    jest
      .spyOn(ProjectCatalogs, "forgetProjects")
      .mockImplementation((async () => {
        recorded.catalogsForgotten++;
      }) as never);
    jest.spyOn(MonitorMetricUtil, "getRetentionDays").mockResolvedValue(30);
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
      .spyOn(DataStoreService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined as never);

    const result: TableHealthIngestResult =
      await TableHealthIngest.recordSnapshot({
        store: {
          id: STORE_ID,
          projectId: PROJECT_ID,
          name: "contoso",
          kind: DataStoreKind.Dataverse,
        },
        snapshot: {
          engine: "dataverse",
          collectedAt: NOW.toISOString(),
          isComplete: true,
          warnings: [],
          tables: [],
          ...snapshot,
        } as TableHealthSnapshot,
      });

    return { result, ...recorded };
  }

  const EXISTING: Array<DataAsset> = [
    asset(1, "dbo.aiinsightcard"),
    asset(2, "dbo.flowlog"),
    // Taken off the environment: dropped, as ever.
    asset(3, "dbo.cr8a3_gone"),
    // Dropped before, and still unwatched: forgotten too.
    asset(4, "dbo.agentactivity", true),
  ];

  test("forgets them with what they had, in one delete of this store's tables, and calls none dropped", async () => {
    const recorded: Recorded = await ingest(EXISTING, {
      unwatchedTables: unwatched(
        "aiinsightcard",
        "flowlog",
        "agentactivity",
        // Never watched: nothing to forget.
        "systemuser",
      ),
    });

    expect(recorded.deletes).toEqual([
      [idOf(1).toString(), idOf(2).toString(), idOf(4).toString()],
    ]);
    expect(recorded.deleteQueries[0]!["projectId"]).toEqual(PROJECT_ID);
    expect(recorded.deleteQueries[0]!["dataStoreId"]).toEqual(STORE_ID);
    expect(recorded.result.forgotten).toBe(3);
    // Only the table the environment lost is gone from it.
    expect(recorded.dropped).toEqual([idOf(3).toString()]);
    expect(recorded.feed).toEqual(["**dbo.cr8a3_gone** is gone from contoso."]);
    expect(recorded.result.dropped).toBe(1);
    // The project's catalog is read again on every server: the tables are matched against no more.
    expect(recorded.catalogsForgotten).toBe(1);
  });

  test("a snapshot that says nothing of them - another engine, an older probe - forgets nothing", async () => {
    const recorded: Recorded = await ingest(EXISTING, {});

    expect(recorded.deletes).toEqual([]);
    expect(recorded.result.forgotten).toBe(0);
    // As before #12552: a complete collection that saw none of them calls them dropped.
    expect(recorded.dropped).toEqual([
      idOf(1).toString(),
      idOf(2).toString(),
      idOf(3).toString(),
    ]);
  });

  test("a table the snapshot holds is never forgotten, whatever else it says", async () => {
    const recorded: Recorded = await ingest([asset(1, "dbo.account")], {
      isComplete: false,
      tables: [],
      unwatchedTables: [],
    });

    expect(recorded.deletes).toEqual([]);
    expect(recorded.dropped).toEqual([]);
  });

  test("a collection cut short still forgets the tables it says are not watched, and calls nothing dropped", async () => {
    const recorded: Recorded = await ingest(EXISTING, {
      isComplete: false,
      unwatchedTables: unwatched("flowlog"),
    });

    expect(recorded.deletes).toEqual([[idOf(2).toString()]]);
    expect(recorded.dropped).toEqual([]);
  });

  test("a delete that fails never fails the collection: it is said in the log, and none is called dropped", async () => {
    const recorded: Recorded = await ingest(
      EXISTING,
      { unwatchedTables: unwatched("aiinsightcard", "flowlog") },
      { failDeletes: true },
    );

    expect(recorded.deletes).toHaveLength(1);
    expect(recorded.result.forgotten).toBe(0);
    // Tried again at the next collection; never "is gone from".
    expect(recorded.dropped).toEqual([idOf(3).toString()]);
    expect(recorded.feed).toEqual(["**dbo.cr8a3_gone** is gone from contoso."]);
    expect(logger.error).toHaveBeenCalledWith(
      `Data Observability: could not forget 2 tables of store ${STORE_ID.toString()} that are no longer watched`,
    );
  });

  test("hundreds are forgotten a hundred to a delete", async () => {
    const many: Array<DataAsset> = Array.from(
      { length: 334 },
      (_: unknown, index: number): DataAsset => {
        return asset(index + 1, `dbo.mstable${index}`);
      },
    );
    const recorded: Recorded = await ingest(many, {
      unwatchedTables: unwatched(
        ...many.map((row: DataAsset): string => {
          return row.assetKey!.slice(4);
        }),
      ),
    });

    expect(
      recorded.deletes.map((ids: Array<string>): number => {
        return ids.length;
      }),
    ).toEqual([100, 100, 100, 34]);
    expect(new Set(recorded.deletes.flat()).size).toBe(334);
    expect(recorded.result.forgotten).toBe(334);
    expect(recorded.dropped).toEqual([]);
  });
});

describe("a probe's collection of a Dataverse environment", () => {
  function store(fields: Partial<DataStore> = {}): DataStore {
    const row: DataStore = new DataStore();

    row.id = STORE_ID;
    row.projectId = PROJECT_ID;
    row.kind = DataStoreKind.Dataverse;
    row.probeConnectionVariable = "CONTOSO_DATAVERSE";
    Object.assign(row, fields);

    return row;
  }

  test("is handed the tables named on the store, and the probe's collection watches them", () => {
    const work: DataObservabilityProbeStoreWork | null = buildProbeCollectWork(
      store({ watchedTables: ["msdyn_workorder", "msdyn_customerasset"] }),
      [],
      NOW,
    );

    expect(work!.watchedTables).toEqual([
      "msdyn_workorder",
      "msdyn_customerasset",
    ]);

    // The probe reads the item as it reads any other: strictly.
    const read: DataObservabilityProbeStoreWork | null = readProbeCollectWork(
      JSON.parse(JSON.stringify(work)),
    );

    expect(read!.watchedTables).toEqual([
      "msdyn_workorder",
      "msdyn_customerasset",
    ]);
    expect(buildProbeCollectOptions(read!).watchedTables).toEqual([
      "msdyn_workorder",
      "msdyn_customerasset",
    ]);
  });

  test("a store that names none hands nothing, and what is no list of logical names is read as none", () => {
    expect(buildProbeCollectWork(store(), [], NOW)!).not.toHaveProperty(
      "watchedTables",
    );
    expect(
      buildProbeCollectWork(store({ watchedTables: [] }), [], NOW)!,
    ).not.toHaveProperty("watchedTables");

    const item: JSONObject = {
      dataStoreId: STORE_ID.toString(),
      engine: "dataverse",
      probeConnectionVariable: "CONTOSO_DATAVERSE",
    };

    for (const value of ["msdyn_workorder", { tables: [] }, [42, null]]) {
      const read: DataObservabilityProbeStoreWork | null = readProbeCollectWork(
        { ...item, watchedTables: value as never },
      );

      expect(read).not.toHaveProperty("watchedTables");
      expect(buildProbeCollectOptions(read!)).not.toHaveProperty(
        "watchedTables",
      );
    }

    // A name that is no logical name is left out, and the rest kept.
    expect(
      readProbeCollectWork({
        ...item,
        watchedTables: ["Work Order", "MSDYN_WORKORDER", "msdyn_workorder"],
      })!.watchedTables,
    ).toEqual(["msdyn_workorder"]);
  });

  test("the probe's report brings the unwatched tables back, read strictly and bounded", () => {
    const report: JSONObject = {
      engine: "dataverse",
      collectedAt: NOW.toISOString(),
      tables: [],
      isComplete: true,
      warnings: [],
    };

    expect(
      readTableHealthSnapshot(
        {
          ...report,
          unwatchedTables: [
            { schema: "dbo", name: "aiinsightcard" },
            { schema: "dbo", name: "" },
            { schema: "dbo" },
            "flowlog",
            null,
            { schema: "dbo", name: "flowlog" },
          ],
        },
        NOW,
      )!.unwatchedTables,
    ).toEqual(unwatched("aiinsightcard", "flowlog"));

    const many: Array<JSONObject> = Array.from(
      { length: MAX_UNWATCHED_TABLES_PER_COLLECTION + 5 },
      (_: unknown, index: number): JSONObject => {
        return { schema: "dbo", name: `t${index}` };
      },
    );

    expect(
      readTableHealthSnapshot({ ...report, unwatchedTables: many }, NOW)!
        .unwatchedTables,
    ).toHaveLength(MAX_UNWATCHED_TABLES_PER_COLLECTION);
  });

  test("an older probe says nothing of them, and then no table is forgotten", () => {
    const report: JSONObject = {
      engine: "dataverse",
      collectedAt: NOW.toISOString(),
      tables: [],
      isComplete: true,
      warnings: [],
    };

    expect(readTableHealthSnapshot(report, NOW)!).not.toHaveProperty(
      "unwatchedTables",
    );
    expect(
      readTableHealthSnapshot({ ...report, unwatchedTables: "all" }, NOW)!,
    ).not.toHaveProperty("unwatchedTables");
  });
});

describe("a store made with tables named to watch", () => {
  type CreateHook = (
    createBy: CreateBy<DataStore>,
  ) => Promise<OnCreate<DataStore>>;

  function onBeforeCreate(): CreateHook {
    const service: { onBeforeCreate: CreateHook } =
      DataStoreService as unknown as { onBeforeCreate: CreateHook };

    return service.onBeforeCreate.bind(DataStoreService);
  }

  function dataverseStore(watchedTables?: unknown): DataStore {
    const store: DataStore = new DataStore();

    store.projectId = PROJECT_ID;
    store.kind = DataStoreKind.Dataverse;
    store.name = "contoso";

    if (watchedTables !== undefined) {
      store.watchedTables = watchedTables as Array<string>;
    }

    return store;
  }

  test("keeps each table once, by its logical name", async () => {
    const created: OnCreate<DataStore> = await onBeforeCreate()({
      data: dataverseStore([
        "MSDYN_WorkOrder",
        " msdyn_workorder ",
        "msdyn_customerasset",
      ]),
      props: { isRoot: true },
    });

    expect(created.createBy.data.watchedTables).toEqual([
      "msdyn_workorder",
      "msdyn_customerasset",
    ]);
  });

  test("keeps none when only blank lines are written", async () => {
    const created: OnCreate<DataStore> = await onBeforeCreate()({
      data: dataverseStore("  \n , "),
      props: { isRoot: true },
    });

    expect(created.createBy.data.watchedTables).toBeNull();
  });

  test("refuses a display name, saying which one", async () => {
    await expect(
      onBeforeCreate()({
        data: dataverseStore(["msdyn_workorder", "Work Order"]),
        props: { isRoot: true },
      }),
    ).rejects.toThrow(`"Work Order" is not a table's logical name.`);
  });

  test("leaves a store that names none as it was", async () => {
    const created: OnCreate<DataStore> = await onBeforeCreate()({
      data: dataverseStore(),
      props: { isRoot: true },
    });

    expect(created.createBy.data.watchedTables).toBeUndefined();
  });
});
