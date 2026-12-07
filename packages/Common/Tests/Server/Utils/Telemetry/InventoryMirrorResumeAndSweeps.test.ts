import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import InventoryItem from "../../../../Models/DatabaseModels/InventoryItem";
import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import CloudResourceService from "../../../../Server/Services/CloudResourceService";
import DatabaseService from "../../../../Server/Services/DatabaseService";
import DockerHostService from "../../../../Server/Services/DockerHostService";
import InventoryItemService from "../../../../Server/Services/InventoryItemService";
import IoTDeviceService from "../../../../Server/Services/IoTDeviceService";
import NetworkDeviceService from "../../../../Server/Services/NetworkDeviceService";
import PodmanHostService from "../../../../Server/Services/PodmanHostService";
import RumApplicationService from "../../../../Server/Services/RumApplicationService";
import ServerlessFunctionService from "../../../../Server/Services/ServerlessFunctionService";
import JobDeadline from "../../../../Server/Utils/JobDeadline";
import logger from "../../../../Server/Utils/Logger";
import {
  ErasedInventorySource,
  INVENTORY_MIRROR_CACHE_NAMESPACE,
  INVENTORY_MIRROR_CURSOR_KEY,
  INVENTORY_MIRROR_CURSOR_TTL_SECONDS,
  INVENTORY_ORPHAN_SWEEP_TTL_SECONDS,
  INVENTORY_SOURCES,
  InventoryMirrorCursor,
  InventoryRowProjection,
  InventorySourcePage,
  InventorySyncPassResult,
  InventorySyncResult,
  inventoryOrphanSweepKey,
  parseInventoryMirrorCursor,
  syncAllInventorySources,
  syncInventorySource,
} from "../../../../Server/Utils/Telemetry/InventoryEntityRegistry";
import DatabaseNotConnectedException from "../../../../Types/Exception/DatabaseNotConnectedException";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import EntityType from "../../../../Types/Telemetry/EntityType";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";
import { FindOperator } from "typeorm";

/*
 * THE INVENTORY MIRROR'S PLACE, AND ITS ORPHAN SWEEPS (#12160).
 *
 * Every fifteen minutes the mirror (InventoryEntityRegistry) copies seven
 * tables into the Inventory, and sweeps each table's registry rows for
 * orphans. It started every pass with the first table, so a pass that hit
 * its deadline never reached the last tables, and it swept every table's
 * registry rows every pass, whether the table had lost a row or not.
 *
 * Now a pass keeps its place in Valkey and the next one carries on from it,
 * and a table is swept only when Postgres has counted a row deleted from it
 * since its last complete sweep, or a day after it. These tests run whole
 * passes over seven fake tables and an in-memory registry, with Valkey
 * faked as a map. The counter itself is shown on a real Postgres
 * (InventoryMirrorPostgres).
 */

const PROJECT_ID: ObjectID = ObjectID.generate();

// Every source's own table, read through its service, in the mirror's order.
const SOURCE_SERVICES: Array<DatabaseService<BaseModel>> = [
  NetworkDeviceService,
  CloudResourceService,
  ServerlessFunctionService,
  RumApplicationService,
  IoTDeviceService,
  DockerHostService,
  PodmanHostService,
] as unknown as Array<DatabaseService<BaseModel>>;

type FindByCall = {
  query: JSONObject;
  sort?: JSONObject;
  skip?: number;
  limit?: number;
};

// What a pass read, in order: a table's page, a registry page, a lookup.
type Read =
  | { kind: "rows"; resourceType: string; afterId: string | undefined }
  | { kind: "registry"; entityType: string; afterId: string | undefined }
  | { kind: "lookup"; entityType: string }
  | { kind: "live"; resourceType: string }
  | { kind: "count"; resourceType: string };

// The value a FindOperator was built with (QueryHelper.any, greaterThan).
function operand(condition: unknown): unknown {
  expect(condition).toBeInstanceOf(FindOperator);
  return Object.values(
    (condition as FindOperator<unknown>).objectLiteralParameters || {},
  )[0];
}

function sortedIds(count: number): Array<string> {
  return Array.from({ length: count }, () => {
    return ObjectID.generate().toString();
  }).sort();
}

interface FakeTable {
  source: ErasedInventorySource;
  rows: Map<string, InventoryRowProjection>;
  // The deleted-row count Postgres reports for the table.
  deleted: number;
  // False: reading the count fails.
  countReadable: boolean;
}

let tables: Array<FakeTable>;
let registry: Map<string, InventoryItem>;
let registryByKey: Map<string, InventoryItem>;
let reads: Array<Read>;
let cache: Map<string, { value: string; expiresInSeconds?: number }>;
let cacheDown: boolean;
// What the registry held each time the place was kept.
let placeKeptAt: Array<{ cursor: InventoryMirrorCursor; created: number }>;
let created: number;
// Every page read since the test began; a deadline counts from it.
let pagesReadInAll: number;
let ending: () => void;

function cacheKey(namespace: string, key: string): string {
  return `${namespace}-${key}`;
}

function storedCursor(): InventoryMirrorCursor | null {
  const stored: { value: string } | undefined = cache.get(
    cacheKey(INVENTORY_MIRROR_CACHE_NAMESPACE, INVENTORY_MIRROR_CURSOR_KEY),
  );
  return stored ? parseInventoryMirrorCursor(stored.value) : null;
}

function tableOf(resourceType: string): FakeTable {
  return tables.find((table: FakeTable): boolean => {
    return table.source.resourceType === resourceType;
  })!;
}

function addRows(table: FakeTable, ids: Array<string>): void {
  for (const id of ids) {
    table.rows.set(id, {
      id: new ObjectID(id),
      projectId: PROJECT_ID,
      displayName: `row-${id.slice(0, 8)}`,
      descriptiveAttributes: {},
    });
  }
}

function fill(rowsPerTable: number): void {
  for (const table of tables) {
    addRows(table, sortedIds(rowsPerTable));
  }
}

// A row deleted from its table, and counted by Postgres (or not yet).
function deleteRow(table: FakeTable, id: string, counted: boolean): void {
  table.rows.delete(id);
  if (counted) {
    table.deleted++;
  }
}

function registryRowsOf(entityType: string): Array<InventoryItem> {
  return Array.from(registry.values()).filter((row: InventoryItem): boolean => {
    return row.entityType === entityType;
  });
}

function mirroredIds(table: FakeTable): Set<string> {
  return new Set<string>(
    registryRowsOf(table.source.entityType).map(
      (row: InventoryItem): string => {
        return row.resourceId!.toString();
      },
    ),
  );
}

function readsOf(kind: Read["kind"]): Array<Read> {
  return reads.filter((read: Read): boolean => {
    return read.kind === kind;
  });
}

// The registry pages a pass read, by entity type.
function sweptTypes(): Array<string> {
  return Array.from(
    new Set<string>(
      readsOf("registry").map((read: Read): string => {
        return (read as { entityType: string }).entityType;
      }),
    ),
  );
}

// A deadline that passes once `pages` more pages have been read.
function passingAfter(pages: number): JobDeadline {
  const deadline: JobDeadline = new JobDeadline();
  const startedAt: number = pagesReadInAll;
  ending = (): void => {
    if (pagesReadInAll - startedAt >= pages && !deadline.hasPassed()) {
      deadline.end(new Error("The time limit ran out."));
    }
  };
  return deadline;
}

async function pass(
  deadline: JobDeadline = new JobDeadline(),
): Promise<InventorySyncPassResult> {
  reads = [];
  const result: InventorySyncPassResult =
    await syncAllInventorySources(deadline);
  ending = (): void => {};
  return result;
}

beforeEach(() => {
  registry = new Map<string, InventoryItem>();
  registryByKey = new Map<string, InventoryItem>();
  reads = [];
  cache = new Map<string, { value: string; expiresInSeconds?: number }>();
  cacheDown = false;
  placeKeptAt = [];
  created = 0;
  pagesReadInAll = 0;
  ending = (): void => {};

  expect(SOURCE_SERVICES).toHaveLength(INVENTORY_SOURCES.length);

  for (const level of ["debug", "info", "warn", "error"] as const) {
    jest.spyOn(logger, level).mockImplementation((() => {
      return undefined;
    }) as never);
  }

  tables = INVENTORY_SOURCES.map((source: ErasedInventorySource): FakeTable => {
    const table: FakeTable = {
      source,
      rows: new Map<string, InventoryRowProjection>(),
      deleted: 0,
      countReadable: true,
    };

    jest
      .spyOn(source, "fetchPage")
      .mockImplementation(
        async (data: {
          afterId?: ObjectID | undefined;
          limit: number;
        }): Promise<InventorySourcePage> => {
          const afterId: string | undefined = data.afterId?.toString();
          reads.push({
            kind: "rows",
            resourceType: source.resourceType,
            afterId,
          });
          const ids: Array<string> = Array.from(table.rows.keys())
            .sort()
            .filter((id: string): boolean => {
              return !afterId || id > afterId;
            })
            .slice(0, data.limit);
          pagesReadInAll++;
          ending();
          return {
            rows: ids.map((id: string): InventoryRowProjection => {
              return table.rows.get(id)!;
            }),
            lastId:
              ids.length > 0 ? new ObjectID(ids[ids.length - 1]!) : undefined,
            readCount: ids.length,
          };
        },
      );

    jest
      .spyOn(source, "findLiveIds")
      .mockImplementation(
        async (ids: Array<ObjectID>): Promise<Set<string>> => {
          reads.push({ kind: "live", resourceType: source.resourceType });
          return new Set<string>(
            ids
              .map((id: ObjectID): string => {
                return id.toString();
              })
              .filter((id: string): boolean => {
                return table.rows.has(id);
              }),
          );
        },
      );

    jest
      .spyOn(
        source as unknown as {
          readDeletedRowCount: () => Promise<string | null>;
        },
        "readDeletedRowCount",
      )
      .mockImplementation(async (): Promise<string | null> => {
        reads.push({ kind: "count", resourceType: source.resourceType });
        if (!table.countReadable) {
          throw new Error("permission denied for function");
        }
        return String(table.deleted);
      });

    return table;
  });

  jest.spyOn(InventoryItemService, "findBy").mockImplementation((async (
    call: FindByCall,
  ): Promise<Array<InventoryItem>> => {
    const entityType: string = call.query["entityType"] as string;

    // The forward pass's lookup of a page's registry rows by key.
    if (call.query["entityKey"] !== undefined) {
      reads.push({ kind: "lookup", entityType });
      return (operand(call.query["entityKey"]) as Array<string>)
        .map((key: string): InventoryItem | undefined => {
          return registryByKey.get(key);
        })
        .filter((row: InventoryItem | undefined): boolean => {
          return Boolean(row);
        }) as Array<InventoryItem>;
    }

    // A keyset page of the registry rows of one type.
    const afterId: string | undefined =
      call.query["_id"] !== undefined
        ? (operand(call.query["_id"]) as string)
        : undefined;
    reads.push({ kind: "registry", entityType, afterId });
    pagesReadInAll++;
    ending();
    return registryRowsOf(entityType)
      .sort((a: InventoryItem, b: InventoryItem): number => {
        return a._id!.localeCompare(b._id!);
      })
      .filter((row: InventoryItem): boolean => {
        return !afterId || row._id! > afterId;
      })
      .slice(0, call.limit);
  }) as never);

  jest.spyOn(InventoryItemService, "create").mockImplementation((async (data: {
    data: InventoryItem;
  }): Promise<InventoryItem> => {
    const row: InventoryItem = data.data;
    row._id = ObjectID.generate().toString();
    row.isArchived = false;
    registry.set(row._id, row);
    registryByKey.set(row.entityKey!, row);
    created++;
    return row;
  }) as never);

  jest
    .spyOn(InventoryItemService, "updateOneById")
    .mockImplementation((async (data: {
      id: ObjectID;
      data: JSONObject;
    }): Promise<void> => {
      Object.assign(registry.get(data.id.toString())!, data.data);
    }) as never);

  jest
    .spyOn(InventoryItemService, "hardDeleteBy")
    .mockImplementation((async (data: {
      query: JSONObject;
    }): Promise<number> => {
      const ids: Array<string> = operand(data.query["_id"]) as Array<string>;
      for (const id of ids) {
        const row: InventoryItem | undefined = registry.get(id);
        if (row) {
          registry.delete(id);
          registryByKey.delete(row.entityKey!);
        }
      }
      return ids.length;
    }) as never);

  jest
    .spyOn(InventoryItemService, "updateBy")
    .mockImplementation((async (data: {
      query: JSONObject;
    }): Promise<number> => {
      const ids: Array<string> = operand(data.query["_id"]) as Array<string>;
      for (const id of ids) {
        registry.get(id)!.isArchived = true;
      }
      return ids.length;
    }) as never);

  jest
    .spyOn(GlobalCache, "getString")
    .mockImplementation(
      async (namespace: string, key: string): Promise<string | null> => {
        if (cacheDown) {
          throw new DatabaseNotConnectedException("Cache is not connected");
        }
        return cache.get(cacheKey(namespace, key))?.value ?? null;
      },
    );

  jest
    .spyOn(GlobalCache, "setString")
    .mockImplementation(
      async (
        namespace: string,
        key: string,
        value: string,
        options?: { expiresInSeconds?: number },
      ): Promise<void> => {
        if (cacheDown) {
          throw new DatabaseNotConnectedException("Cache is not connected");
        }
        expect(namespace).toBe(INVENTORY_MIRROR_CACHE_NAMESPACE);
        cache.set(cacheKey(namespace, key), {
          value,
          ...(options?.expiresInSeconds !== undefined
            ? { expiresInSeconds: options.expiresInSeconds }
            : {}),
        });
        if (key === INVENTORY_MIRROR_CURSOR_KEY) {
          placeKeptAt.push({
            cursor: parseInventoryMirrorCursor(value)!,
            created,
          });
        }
      },
    );

  jest
    .spyOn(GlobalCache, "deleteKey")
    .mockImplementation(
      async (namespace: string, key: string): Promise<void> => {
        if (cacheDown) {
          throw new DatabaseNotConnectedException("Cache is not connected");
        }
        cache.delete(cacheKey(namespace, key));
      },
    );
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a pass over inventory that has not changed", () => {
  test("10,000 rows in each of the seven tables: the second pass reads each table and its lookups, and no registry row, as no table lost a row", async () => {
    fill(10000);

    const first: InventorySyncPassResult = await pass();

    expect(first.created).toBe(70000);
    // Never swept before: every table's registry rows are read.
    expect(readsOf("registry")).toHaveLength(7 * 11);
    expect(readsOf("live")).toHaveLength(7 * 10);

    const second: InventorySyncPassResult = await pass();

    expect(second).toEqual({
      created: 0,
      updated: 0,
      deleted: 0,
      archived: 0,
      stoppedAtDeadline: false,
    });
    // Ten full pages of each table, and the empty one that ends it.
    expect(readsOf("rows")).toHaveLength(7 * 11);
    expect(readsOf("lookup")).toHaveLength(7 * 10);
    expect(readsOf("count")).toHaveLength(7);
    // Half of what the first pass read: no registry page, no liveness check.
    expect(readsOf("registry")).toHaveLength(0);
    expect(readsOf("live")).toHaveLength(0);
  });

  test("each table's complete sweep is recorded with the count it began at, for a day", async () => {
    fill(10);
    tableOf("CloudResource").deleted = 42;

    await pass();

    for (const table of tables) {
      expect(
        cache.get(
          cacheKey(
            INVENTORY_MIRROR_CACHE_NAMESPACE,
            inventoryOrphanSweepKey(table.source.resourceType),
          ),
        ),
      ).toEqual({
        value: String(table.deleted),
        expiresInSeconds: INVENTORY_ORPHAN_SWEEP_TTL_SECONDS,
      });
    }
    expect(INVENTORY_ORPHAN_SWEEP_TTL_SECONDS).toBe(24 * 60 * 60);
  });

  test("a table whose last sweep has run out (a day later) is swept again, its count unchanged", async () => {
    fill(10);
    await pass();

    cache.delete(
      cacheKey(
        INVENTORY_MIRROR_CACHE_NAMESPACE,
        inventoryOrphanSweepKey("DockerHost"),
      ),
    );
    await pass();

    expect(sweptTypes()).toEqual([EntityType.DockerHost]);
  });
});

describe("a change is mirrored within one pass", () => {
  test("a row created in one table, renamed in another and deleted from a third: the next pass mirrors all three, and sweeps only the table that lost a row", async () => {
    fill(2500);
    await pass();

    const network: FakeTable = tableOf("NetworkDevice");
    const cloud: FakeTable = tableOf("CloudResource");
    const iot: FakeTable = tableOf("IoTDevice");

    const added: string = ObjectID.generate().toString();
    addRows(network, [added]);

    const renamed: string = Array.from(cloud.rows.keys())[1234]!;
    cloud.rows.set(renamed, {
      ...cloud.rows.get(renamed)!,
      displayName: "orders-db (renamed)",
    });

    const gone: string = Array.from(iot.rows.keys())[42]!;
    deleteRow(iot, gone, true);

    const result: InventorySyncPassResult = await pass();

    expect(result).toEqual({
      created: 1,
      updated: 1,
      deleted: 1,
      archived: 0,
      stoppedAtDeadline: false,
    });
    expect(mirroredIds(network).has(added)).toBe(true);
    expect(
      registryRowsOf(EntityType.CloudResource).find(
        (row: InventoryItem): boolean => {
          return row.resourceId!.toString() === renamed;
        },
      )!.displayName,
    ).toBe("orders-db (renamed)");
    expect(mirroredIds(iot).has(gone)).toBe(false);
    expect(sweptTypes()).toEqual([EntityType.IoTDevice]);
  });

  test("an orphan someone typed values into is archived, not deleted, by the sweep its table's lost row makes due", async () => {
    fill(5);
    await pass();

    const docker: FakeTable = tableOf("DockerHost");
    const gone: string = Array.from(docker.rows.keys())[0]!;
    const item: InventoryItem = registryRowsOf(EntityType.DockerHost).find(
      (row: InventoryItem): boolean => {
        return row.resourceId!.toString() === gone;
      },
    )!;
    item.customFields = { "Asset Tag": "DC-0042" };
    deleteRow(docker, gone, true);

    const result: InventorySyncPassResult = await pass();

    expect(result.archived).toBe(1);
    expect(result.deleted).toBe(0);
    expect(registry.get(item._id!)!.isArchived).toBe(true);
  });

  test("a delete Postgres has not counted yet is swept by the pass after the count moves", async () => {
    fill(5);
    await pass();

    const podman: FakeTable = tableOf("PodmanHost");
    const gone: string = Array.from(podman.rows.keys())[2]!;
    // Deleted, its count not yet flushed to the statistics.
    deleteRow(podman, gone, false);

    await pass();
    expect(mirroredIds(podman).has(gone)).toBe(true);
    expect(sweptTypes()).toEqual([]);

    podman.deleted++;
    const result: InventorySyncPassResult = await pass();

    expect(result.deleted).toBe(1);
    expect(mirroredIds(podman).has(gone)).toBe(false);
  });

  test("a table whose count cannot be read is swept every pass, as every table was before, and says so once a pass", async () => {
    fill(5);
    tableOf("RumApplication").countReadable = false;
    tableOf("ServerlessFunction").countReadable = false;
    await pass();

    const warn: SpyInstance<typeof logger.warn> = jest.spyOn(logger, "warn");
    warn.mockClear();
    await pass();

    expect(sweptTypes().sort()).toEqual(
      [EntityType.RumApplication, EntityType.ServerlessFunction].sort(),
    );
    expect(warn).toHaveBeenCalledTimes(1);
    expect(String(warn.mock.calls[0]![0])).toContain(
      "how many rows ServerlessFunction has lost could not be read",
    );
  });
});

describe("a pass cut off at its deadline", () => {
  test("is carried on by the next pass from the page after the last one it read, and the last table is reached within as many passes as the pages take", async () => {
    // Three pages of each table, and three of its registry rows: 42 pages.
    fill(2500);
    const pagesPerPass: number = 4;
    const pagesInAll: number = 7 * 3 * 2;
    let passes: number = 0;
    const everyPage: Array<string> = [];

    for (;;) {
      const result: InventorySyncPassResult = await pass(
        passingAfter(pagesPerPass),
      );
      passes++;

      const pages: Array<Read> = reads.filter((read: Read): boolean => {
        return read.kind === "rows" || read.kind === "registry";
      });
      expect(pages.length).toBeLessThanOrEqual(pagesPerPass);
      everyPage.push(
        ...pages.map((page: Read): string => {
          return JSON.stringify(page);
        }),
      );

      if (!result.stoppedAtDeadline) {
        break;
      }
      expect(passes).toBeLessThan(20);
    }

    // Each pass carried on after the page the pass before it read last.
    expect(everyPage).toHaveLength(pagesInAll);
    expect(new Set<string>(everyPage).size).toBe(pagesInAll);
    expect(passes).toBe(Math.ceil(pagesInAll / pagesPerPass));
    for (const table of tables) {
      expect(mirroredIds(table).size).toBe(2500);
    }
    expect(created).toBe(7 * 2500);
    // The pass that reached the end cleared its place.
    expect(storedCursor()).toBeNull();
  });

  test("read the same first pages every time when it kept no place (Valkey down), and never reached the last table: what each pass did before", async () => {
    fill(2500);
    cacheDown = true;

    for (let attempt: number = 0; attempt < 5; attempt++) {
      await pass(passingAfter(4));
      expect(readsOf("rows")[0]).toEqual({
        kind: "rows",
        resourceType: "NetworkDevice",
        afterId: undefined,
      });
    }

    expect(mirroredIds(tableOf("PodmanHost")).size).toBe(0);
  });

  test("keeps the place before each page is written, so a page whose writes bring the worker down is passed over next time", async () => {
    fill(2500);
    await pass(passingAfter(2));

    const network: Array<string> = Array.from(
      tableOf("NetworkDevice").rows.keys(),
    ).sort();
    const pagePlaces: Array<{
      cursor: InventoryMirrorCursor;
      created: number;
    }> = placeKeptAt.filter(
      (kept: { cursor: InventoryMirrorCursor; created: number }): boolean => {
        return kept.cursor.afterId !== undefined;
      },
    );

    expect(pagePlaces).toEqual([
      {
        cursor: {
          resourceType: "NetworkDevice",
          phase: "mirror",
          afterId: network[999],
        },
        created: 0,
      },
      {
        cursor: {
          resourceType: "NetworkDevice",
          phase: "mirror",
          afterId: network[1999],
        },
        created: 1000,
      },
    ]);
  });

  test("stopped in a table's orphan sweep, the next pass carries the sweep on without the table's rows, and records the count the sweep began at", async () => {
    fill(2500);
    const cloud: FakeTable = tableOf("CloudResource");
    cloud.deleted = 7;

    // The first table, then the second table's rows and one registry page.
    await pass(passingAfter(6 + 4));

    const stopped: InventoryMirrorCursor | null = storedCursor();
    expect(stopped).toEqual({
      resourceType: "CloudResource",
      phase: "orphans",
      afterId: registryRowsOf(EntityType.CloudResource)
        .map((row: InventoryItem): string => {
          return row._id!;
        })
        .sort()[999],
      deletedRowCount: "7",
    });

    // A row deleted while the sweep is under way moves the count on.
    deleteRow(cloud, Array.from(cloud.rows.keys())[0]!, true);

    await pass();

    // The sweep goes on from its second page; the table's rows are not read again.
    expect(reads[0]).toEqual({
      kind: "registry",
      entityType: EntityType.CloudResource,
      afterId: stopped!.afterId,
    });
    expect(
      readsOf("rows").filter((read: Read): boolean => {
        return (
          (read as { resourceType: string }).resourceType === "CloudResource"
        );
      }),
    ).toHaveLength(0);
    expect(
      cache.get(
        cacheKey(
          INVENTORY_MIRROR_CACHE_NAMESPACE,
          inventoryOrphanSweepKey("CloudResource"),
        ),
      )!.value,
    ).toBe("7");

    // So the pass after it sweeps the table again, for the row lost meanwhile.
    await pass();
    expect(sweptTypes()).toEqual([EntityType.CloudResource]);
    expect(mirroredIds(cloud).size).toBe(2499);
  });

  test("whose deadline passes between two tables keeps its place at the start of the next table", async () => {
    fill(5);
    // The first table's page and its registry page.
    await pass(passingAfter(2));

    expect(storedCursor()).toEqual({
      resourceType: "CloudResource",
      phase: "mirror",
    });

    await pass();
    expect(reads[0]).toEqual({
      kind: "rows",
      resourceType: "CloudResource",
      afterId: undefined,
    });
  });

  test("a pass that reaches the end clears its place, and the next one starts with the first table", async () => {
    fill(5);
    await pass(passingAfter(3));
    expect(storedCursor()).not.toBeNull();

    await pass();
    expect(storedCursor()).toBeNull();
    expect(GlobalCache.deleteKey).toHaveBeenCalledWith(
      INVENTORY_MIRROR_CACHE_NAMESPACE,
      INVENTORY_MIRROR_CURSOR_KEY,
    );

    await pass();
    expect(reads[0]).toEqual({
      kind: "rows",
      resourceType: "NetworkDevice",
      afterId: undefined,
    });
  });

  test("the place is kept for a day", async () => {
    fill(5);
    await pass(passingAfter(1));

    expect(
      cache.get(
        cacheKey(INVENTORY_MIRROR_CACHE_NAMESPACE, INVENTORY_MIRROR_CURSOR_KEY),
      )!.expiresInSeconds,
    ).toBe(INVENTORY_MIRROR_CURSOR_TTL_SECONDS);
    expect(INVENTORY_MIRROR_CURSOR_TTL_SECONDS).toBe(24 * 60 * 60);
  });

  test.each([
    ["not JSON", "{"],
    ["a table no longer mirrored", `{"resourceType":"Gone","phase":"mirror"}`],
    [
      "a row id that is not one",
      `{"resourceType":"IoTDevice","phase":"mirror","afterId":"1; DROP TABLE"}`,
    ],
    ["a phase there is not", `{"resourceType":"IoTDevice","phase":"later"}`],
  ])(
    "a place that holds %s is passed over: the pass starts with the first table",
    async (_what: string, value: string) => {
      fill(5);
      cache.set(
        cacheKey(INVENTORY_MIRROR_CACHE_NAMESPACE, INVENTORY_MIRROR_CURSOR_KEY),
        { value },
      );

      const result: InventorySyncPassResult = await pass();

      expect(reads[0]).toEqual({
        kind: "rows",
        resourceType: "NetworkDevice",
        afterId: undefined,
      });
      expect(result.created).toBe(35);
    },
  );
});

describe("without Valkey", () => {
  test("every pass starts with the first table and sweeps every table, as passes did before, and says so once a pass", async () => {
    fill(5);
    cacheDown = true;
    await pass();

    const warn: SpyInstance<typeof logger.warn> = jest.spyOn(logger, "warn");
    warn.mockClear();
    const result: InventorySyncPassResult = await pass();

    expect(result.stoppedAtDeadline).toBe(false);
    expect(reads[0]).toEqual({
      kind: "rows",
      resourceType: "NetworkDevice",
      afterId: undefined,
    });
    expect(sweptTypes()).toHaveLength(7);
    expect(warn).toHaveBeenCalledTimes(1);
    expect(String(warn.mock.calls[0]![0])).toContain(
      "where the last pass stopped could not be read",
    );
  });
});

describe("one table reconciled on its own (syncInventorySource)", () => {
  test("reads its rows and sweeps its registry rows from the start, and keeps no place", async () => {
    fill(5);
    const network: FakeTable = tableOf("NetworkDevice");
    await syncInventorySource(network.source);
    reads = [];

    const result: InventorySyncResult = await syncInventorySource(
      network.source,
    );

    expect(result).toEqual({ created: 0, updated: 0, deleted: 0, archived: 0 });
    expect(sweptTypes()).toEqual([EntityType.NetworkDevice]);
    expect(readsOf("count")).toHaveLength(0);
    expect(GlobalCache.getString).not.toHaveBeenCalled();
    expect(GlobalCache.setString).not.toHaveBeenCalled();
  });
});

describe("parseInventoryMirrorCursor", () => {
  test("reads back what a pass keeps", () => {
    const cursor: InventoryMirrorCursor = {
      resourceType: "CloudResource",
      phase: "orphans",
      afterId: ObjectID.generate().toString(),
      deletedRowCount: "12",
    };

    expect(parseInventoryMirrorCursor(JSON.stringify(cursor))).toEqual(cursor);
    expect(
      parseInventoryMirrorCursor(
        JSON.stringify({ resourceType: "IoTDevice", phase: "mirror" }),
      ),
    ).toEqual({ resourceType: "IoTDevice", phase: "mirror" });
  });

  test.each([
    "[]",
    "null",
    `{"phase":"mirror"}`,
    `{"resourceType":"IoTDevice","phase":"mirror","deletedRowCount":12}`,
    `{"resourceType":"IoTDevice","phase":"mirror","afterId":42}`,
  ])("refuses %s", (value: string) => {
    expect(parseInventoryMirrorCursor(value)).toBeNull();
  });
});

describe("a table's deleted-row count", () => {
  test.each(
    INVENTORY_SOURCES.map(
      (source: ErasedInventorySource, index: number): [string, number] => {
        return [source.resourceType, index];
      },
    ),
  )(
    "%s's is read from Postgres's statistics for its own table, by a raw query (which goes to the primary)",
    async (resourceType: string, index: number) => {
      jest.restoreAllMocks();
      const query: Mock<
        (sql: string, parameters: Array<string>) => Promise<unknown>
      > = jest.fn(
        async (_sql: string, _parameters: Array<string>): Promise<unknown> => {
          return [{ deleted: "1234" }];
        },
      );
      jest
        .spyOn(SOURCE_SERVICES[index]!, "getRepository")
        .mockReturnValue({ manager: { query } } as never);

      const source: ErasedInventorySource = INVENTORY_SOURCES[index]!;
      expect(source.resourceType).toBe(resourceType);

      expect(await source.readDeletedRowCount!()).toBe("1234");
      expect(query).toHaveBeenCalledTimes(1);
      expect(query.mock.calls[0]![0]).toBe(
        `SELECT pg_stat_get_tuples_deleted(to_regclass($1))::text AS "deleted"`,
      );
      expect(query.mock.calls[0]![1]).toEqual([
        `"${SOURCE_SERVICES[index]!.getModel().tableName}"`,
      ]);
    },
  );

  test("is null for a table Postgres does not know", async () => {
    jest.restoreAllMocks();
    jest.spyOn(NetworkDeviceService, "getRepository").mockReturnValue({
      manager: {
        query: async (): Promise<unknown> => {
          return [{ deleted: null }];
        },
      },
    } as never);

    expect(await INVENTORY_SOURCES[0]!.readDeletedRowCount!()).toBeNull();
  });
});
