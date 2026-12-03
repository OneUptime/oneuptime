import DataSecurityTracedAccess, {
  isTracedUseMoved,
  MAX_TRACED_ACCESS_ENTRIES,
  planTracedAccessWrites,
  TRACED_ACCESS_CREATE_BATCH_SIZE,
  TRACED_ACCESS_VIA,
  TRACED_USE_REFRESH_IN_MS,
  TracedAccessWrites,
  TracedUse,
  tracedAccessEntry,
} from "../../../../Server/Utils/DataSecurity/DataSecurityTracedAccess";
import {
  ACCESS_COMPARE_SELECT,
  ACCESS_READ_PAGE_SIZE,
  ACCESS_REVOKE_BATCH_SIZE,
  ACCESS_SEEN_REFRESH_IN_MS,
} from "../../../../Server/Utils/DataSecurity/DataSecurityDiscovery";
import DataStoreAccessService from "../../../../Server/Services/DataStoreAccessService";
import logger from "../../../../Server/Utils/Logger";
import DataStoreAccess from "../../../../Models/DatabaseModels/DataStoreAccess";
import { getTableColumns } from "../../../../Types/Database/TableColumn";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import {
  DataStoreAccessEntry,
  DataStoreAccessLevel,
  DataStorePrincipalType,
  getDataStoreAccessKey,
} from "../../../../Types/DataSecurity/DataStoreAccess";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { FindOperator } from "typeorm";

/*
 * The services seen using a store, as who can reach it
 * (DataSecurityTracedAccess): each one an access entry of the store - the
 * service by its id, Read, seen in traces, last used when the service map
 * last saw the call - made, brought up to date, and taken away once the
 * service stops calling the store. Each evaluation writes only what changed
 * (#12492): an entry seen again as it is is only marked seen twice a day,
 * and its last use is written again once it moved an hour, in bulk.
 * DataSecurityDiscoveryWritesPostgres runs the statements.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const STORE_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const OTHER_STORE_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "66666666-6666-4666-8666-666666666666",
);
const NOW: Date = new Date("2026-10-27T12:00:00.000Z");
const SEEN: Date = new Date("2026-10-27T10:00:00.000Z");
const MINUTE_IN_MS: number = 60 * 1000;

let table: Array<DataStoreAccess>;
// Stores whose entries no statement can insert.
let failingStores: Set<string>;
let readSpy: jest.SpyInstance;
let createSpy: jest.SpyInstance;
let updateSpy: jest.SpyInstance;
let usedSpy: jest.SpyInstance;
let seenSpy: jest.SpyInstance;
let deleteSpy: jest.SpyInstance;
let errorSpy: jest.SpyInstance;

function later(minutes: number, from: Date = NOW): Date {
  return new Date(from.getTime() + minutes * MINUTE_IN_MS);
}

// The ids a QueryHelper.anyOfIds condition holds.
function idsOfCondition(condition: unknown): Array<string> {
  if (!(condition instanceof FindOperator)) {
    return [];
  }

  const parameter: unknown = Object.values(
    condition.objectLiteralParameters || {},
  )[0];

  return (Array.isArray(parameter) ? parameter : [parameter]).map(
    (value: unknown): string => {
      return String(value);
    },
  );
}

function rowOf(id: ObjectID | string): DataStoreAccess | undefined {
  return table.find((entry: DataStoreAccess) => {
    return entry.id?.toString() === id.toString();
  });
}

beforeEach(() => {
  table = [];
  failingStores = new Set();
  readSpy = jest
    .spyOn(DataStoreAccessService, "forEachBatchByKeyset")
    .mockImplementation((async (options: {
      onBatch: (rows: Array<DataStoreAccess>) => Promise<unknown> | unknown;
    }) => {
      const rows: Array<DataStoreAccess> = table.filter(
        (row: DataStoreAccess) => {
          return row.isSeenInTraces;
        },
      );

      await options.onBatch(rows);

      return rows.length;
    }) as never);
  createSpy = jest
    .spyOn(DataStoreAccessService, "createMany")
    .mockImplementation((async (createManyBy: {
      items: Array<DataStoreAccess>;
    }): Promise<Array<DataStoreAccess>> => {
      // One statement: all of its rows, or none.
      const keys: Set<string> = new Set(
        table.map((entry: DataStoreAccess): string => {
          return `${entry.dataStoreId?.toString()}|${entry.accessKey}`;
        }),
      );

      for (const item of createManyBy.items) {
        const key: string = `${item.dataStoreId?.toString()}|${item.accessKey}`;

        if (keys.has(key)) {
          throw new Error("duplicate key value violates unique constraint");
        }

        if (failingStores.has(item.dataStoreId?.toString() || "")) {
          throw new Error("conflict");
        }

        keys.add(key);
      }

      for (const item of createManyBy.items) {
        item.id = ObjectID.generate();
        table.push(item);
      }

      return createManyBy.items;
    }) as never);
  updateSpy = jest
    .spyOn(DataStoreAccessService, "updateColumnsByIdWithoutHooks")
    .mockImplementation((async (data: { id: ObjectID; data: JSONObject }) => {
      const row: DataStoreAccess | undefined = rowOf(data.id);

      for (const [column, value] of Object.entries(data.data)) {
        row?.setColumnValue(column, value as never);
      }
    }) as never);
  usedSpy = jest
    .spyOn(DataStoreAccessService, "markUsed")
    .mockImplementation(
      async (data: {
        uses: Array<{ dataStoreAccessId: ObjectID; lastUsedAt: Date }>;
        seenAt: Date;
      }): Promise<void> => {
        for (const use of data.uses) {
          const row: DataStoreAccess | undefined = rowOf(use.dataStoreAccessId);

          if (row) {
            row.lastUsedAt = use.lastUsedAt;
            row.lastSeenAt = data.seenAt;
          }
        }
      },
    );
  seenSpy = jest
    .spyOn(DataStoreAccessService, "markSeen")
    .mockImplementation(
      async (data: {
        dataStoreAccessIds: Array<ObjectID>;
        seenAt: Date;
        notSeenSince: Date;
      }): Promise<void> => {
        for (const id of data.dataStoreAccessIds) {
          const row: DataStoreAccess | undefined = rowOf(id);

          if (
            row &&
            (!row.lastSeenAt ||
              row.lastSeenAt.getTime() < data.notSeenSince.getTime())
          ) {
            row.lastSeenAt = data.seenAt;
          }
        }
      },
    );
  deleteSpy = jest
    .spyOn(DataStoreAccessService, "deleteBy")
    .mockImplementation((async (deleteBy: { query: JSONObject }) => {
      const ids: Set<string> = new Set(idsOfCondition(deleteBy.query["_id"]));
      const before: number = table.length;

      table = table.filter((entry: DataStoreAccess) => {
        return !ids.has(entry.id?.toString() || "");
      });

      return before - table.length;
    }) as never);
  errorSpy = jest.spyOn(logger, "error").mockImplementation(() => {
    return undefined as never;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

function use(extra: Partial<TracedUse> = {}): TracedUse {
  return {
    dataStoreId: STORE_ID,
    serviceId: SERVICE_ID,
    serviceName: "checkout",
    seenAt: SEEN,
    ...extra,
  };
}

// A service of its own on each of `count` stores.
function usesOf(count: number, seenAt: Date = SEEN): Array<TracedUse> {
  return Array.from({ length: count }, (_: unknown, index: number) => {
    const suffix: string = String(index).padStart(12, "0");

    return use({
      dataStoreId: new ObjectID(`22222222-2222-4222-8222-${suffix}`),
      serviceId: new ObjectID(`66666666-6666-4666-8666-${suffix}`),
      serviceName: `service-${index}`,
      seenAt,
    });
  });
}

function sync(uses: Array<TracedUse>, now: Date = NOW): Promise<void> {
  return DataSecurityTracedAccess.sync({ projectId: PROJECT_ID, uses, now });
}

// Every write mock, cleared: what the next sync writes, from nothing.
function clearWrites(): void {
  for (const spy of [createSpy, updateSpy, usedSpy, seenSpy, deleteSpy]) {
    spy.mockClear();
  }
}

function expectNothingWritten(): void {
  expect(createSpy).not.toHaveBeenCalled();
  expect(updateSpy).not.toHaveBeenCalled();
  expect(usedSpy).not.toHaveBeenCalled();
  expect(seenSpy).not.toHaveBeenCalled();
  expect(deleteSpy).not.toHaveBeenCalled();
}

describe("a service as an access entry", () => {
  test("by its id, reading the store, seen in traces, when the map last saw it", () => {
    expect(tracedAccessEntry(use())).toEqual({
      principal: SERVICE_ID.toString(),
      principalName: "checkout",
      principalType: DataStorePrincipalType.Service,
      accessLevel: DataStoreAccessLevel.Read,
      grantedVia: TRACED_ACCESS_VIA,
      isExternal: false,
      isPublic: false,
      isSeenInTraces: true,
      lastUsedAt: SEEN,
    });
    expect(TRACED_ACCESS_VIA).toBe("Seen in traces");
  });

  test("a service OneUptime holds no record of goes by its name", () => {
    const entry: DataStoreAccessEntry = tracedAccessEntry(
      use({ serviceId: undefined, serviceName: "  legacy-batch  " }),
    );

    expect(entry.principal).toBe("service:legacy-batch");
    expect(entry.principalName).toBe("legacy-batch");
  });
});

describe("whether a last use moved far enough to write (#12492)", () => {
  test("an hour or more either way, or no last use kept: yes; less: no", () => {
    expect(TRACED_USE_REFRESH_IN_MS).toBe(60 * MINUTE_IN_MS);
    expect(isTracedUseMoved(later(60, SEEN), SEEN)).toBe(true);
    expect(isTracedUseMoved(later(-60, SEEN), SEEN)).toBe(true);
    expect(isTracedUseMoved(later(59, SEEN), SEEN)).toBe(false);
    expect(isTracedUseMoved(later(59, SEEN), SEEN.toISOString())).toBe(false);
    expect(isTracedUseMoved(SEEN, SEEN)).toBe(false);
    expect(isTracedUseMoved(SEEN, null)).toBe(true);
    expect(isTracedUseMoved(SEEN, undefined)).toBe(true);
    expect(isTracedUseMoved(SEEN, "not a time")).toBe(true);
  });
});

describe("DataSecurityTracedAccess.sync", () => {
  test("a service seen calling a store is made one of its entries, as root, keyed as the cloud's are", async () => {
    await sync([use()]);

    expect(createSpy).toHaveBeenCalledTimes(1);

    const created: DataStoreAccess = table[0]!;

    expect(created.projectId?.toString()).toBe(PROJECT_ID.toString());
    expect(created.dataStoreId?.toString()).toBe(STORE_ID.toString());
    expect(created.accessKey).toBe(
      getDataStoreAccessKey(tracedAccessEntry(use())),
    );
    expect(created.principal).toBe(SERVICE_ID.toString());
    expect(created.principalName).toBe("checkout");
    expect(created.isSeenInTraces).toBe(true);
    expect(created.lastUsedAt).toEqual(SEEN);
    expect(created.firstSeenAt).toEqual(NOW);
    expect(created.lastSeenAt).toEqual(NOW);
    expect(
      (createSpy.mock.calls[0]![0] as { props: JSONObject }).props,
    ).toEqual({ isRoot: true });

    // Every traced entry of the project, a page at a time, with the columns compared.
    const read: {
      query: JSONObject;
      select: JSONObject;
      batchSize: number;
      props: JSONObject;
    } = readSpy.mock.calls[0]![0] as {
      query: JSONObject;
      select: JSONObject;
      batchSize: number;
      props: JSONObject;
    };

    expect(read.query).toEqual({
      projectId: PROJECT_ID,
      isSeenInTraces: true,
    });
    expect(read.select).toBe(ACCESS_COMPARE_SELECT);
    expect(read.batchSize).toBe(ACCESS_READ_PAGE_SIZE);
    expect(read.props).toEqual({ isRoot: true });
  });

  test("seen again changed, its entry is brought up to date, never made twice", async () => {
    const nextDay: Date = new Date("2026-10-28T09:00:00.000Z");

    await sync([use()]);
    await sync([use({ seenAt: nextDay, serviceName: "checkout-v2" })], nextDay);

    expect(createSpy).toHaveBeenCalledTimes(1);
    expect(updateSpy).toHaveBeenCalledTimes(1);
    expect((updateSpy.mock.calls[0]![0] as { data: JSONObject }).data).toEqual({
      principalName: "checkout-v2",
      lastUsedAt: nextDay,
      lastSeenAt: nextDay,
    });
    expect(usedSpy).not.toHaveBeenCalled();
    expect(table).toHaveLength(1);
    expect(table[0]!.lastUsedAt).toEqual(nextDay);
    expect(table[0]!.lastSeenAt).toEqual(nextDay);
    expect(table[0]!.principalName).toBe("checkout-v2");
  });

  test("seen again as it is, and used within the hour of its last use: nothing is written (#12492)", async () => {
    await sync(usesOf(3));
    clearWrites();

    // Ten minutes on, the map saw each call again 59 minutes after the last.
    await sync(usesOf(3, later(59, SEEN)), later(10));

    expectNothingWritten();
    expect(table).toHaveLength(3);

    for (const row of table) {
      expect(row.lastUsedAt).toEqual(SEEN);
      expect(row.lastSeenAt).toEqual(NOW);
    }
  });

  test("used an hour or more after its last use: every entry's last use in one bulk write, none one at a time (#12492)", async () => {
    await sync(usesOf(3));
    clearWrites();

    const seenAt: Date = later(60, SEEN);

    await sync(usesOf(3, seenAt), later(70));

    expect(updateSpy).not.toHaveBeenCalled();
    expect(createSpy).not.toHaveBeenCalled();
    expect(seenSpy).not.toHaveBeenCalled();
    expect(deleteSpy).not.toHaveBeenCalled();
    expect(usedSpy).toHaveBeenCalledTimes(1);

    const marked: {
      projectId: ObjectID;
      uses: Array<{ dataStoreAccessId: ObjectID; lastUsedAt: Date }>;
      seenAt: Date;
    } = usedSpy.mock.calls[0]![0] as {
      projectId: ObjectID;
      uses: Array<{ dataStoreAccessId: ObjectID; lastUsedAt: Date }>;
      seenAt: Date;
    };

    expect(marked.projectId).toBe(PROJECT_ID);
    expect(marked.seenAt).toEqual(later(70));
    expect(
      marked.uses
        .map((each: { dataStoreAccessId: ObjectID }): string => {
          return each.dataStoreAccessId.toString();
        })
        .sort(),
    ).toEqual(
      table
        .map((row: DataStoreAccess): string => {
          return row.id!.toString();
        })
        .sort(),
    );

    for (const row of table) {
      expect(row.lastUsedAt).toEqual(seenAt);
      expect(row.lastSeenAt).toEqual(later(70));
    }
  });

  test("seen again as it is half a day on: marked seen in one bulk write, and not again within the half day (#12492)", async () => {
    await sync(usesOf(3));
    clearWrites();

    // Half a day on to the minute: still seen within it, so nothing.
    await sync(usesOf(3), later(ACCESS_SEEN_REFRESH_IN_MS / MINUTE_IN_MS));

    expectNothingWritten();

    const halfADayOn: Date = later(
      ACCESS_SEEN_REFRESH_IN_MS / MINUTE_IN_MS + 1,
    );

    await sync(usesOf(3), halfADayOn);

    expect(updateSpy).not.toHaveBeenCalled();
    expect(usedSpy).not.toHaveBeenCalled();
    expect(seenSpy).toHaveBeenCalledTimes(1);

    const marked: {
      projectId: ObjectID;
      dataStoreAccessIds: Array<ObjectID>;
      seenAt: Date;
      notSeenSince: Date;
    } = seenSpy.mock.calls[0]![0] as {
      projectId: ObjectID;
      dataStoreAccessIds: Array<ObjectID>;
      seenAt: Date;
      notSeenSince: Date;
    };

    expect(marked.projectId).toBe(PROJECT_ID);
    expect(marked.dataStoreAccessIds).toHaveLength(3);
    expect(marked.seenAt).toEqual(halfADayOn);
    expect(marked.notSeenSince).toEqual(later(1));

    for (const row of table) {
      expect(row.lastSeenAt).toEqual(halfADayOn);
      expect(row.lastUsedAt).toEqual(SEEN);
    }

    clearWrites();
    await sync(usesOf(3), later(30, halfADayOn));

    expectNothingWritten();
  });

  test("one service on two stores is an entry on each; the same use twice is one, last used when the map last saw it", async () => {
    await sync([
      use(),
      use({ seenAt: later(30, SEEN) }),
      use({ seenAt: later(-30, SEEN) }),
      use({ dataStoreId: OTHER_STORE_ID }),
    ]);

    expect(
      table
        .map((row: DataStoreAccess): string => {
          return row.dataStoreId!.toString();
        })
        .sort(),
    ).toEqual([STORE_ID.toString(), OTHER_STORE_ID.toString()].sort());
    expect(
      table.find((row: DataStoreAccess) => {
        return row.dataStoreId!.toString() === STORE_ID.toString();
      })!.lastUsedAt,
    ).toEqual(later(30, SEEN));

    // Named again in another order: the same entries, nothing written.
    clearWrites();
    await sync(
      [
        use({ dataStoreId: OTHER_STORE_ID }),
        use({ seenAt: later(-30, SEEN) }),
        use({ seenAt: later(30, SEEN) }),
        use(),
      ],
      later(10),
    );

    expectNothingWritten();
  });

  test("a service that stops calling a store is taken away; the cloud's own entries are never read here", async () => {
    const cloud: DataStoreAccess = new DataStoreAccess(ObjectID.generate());
    cloud.dataStoreId = STORE_ID;
    cloud.accessKey = "arn:aws:iam::1:role/app|Read|Bucket policy";
    cloud.isSeenInTraces = false;
    table.push(cloud);

    await sync([use(), use({ dataStoreId: OTHER_STORE_ID })]);
    await sync([use({ dataStoreId: OTHER_STORE_ID })]);

    expect(deleteSpy).toHaveBeenCalledTimes(1);

    const deleteBy: {
      query: JSONObject;
      limit: number;
      skip: number;
      props: JSONObject;
    } = deleteSpy.mock.calls[0]![0] as {
      query: JSONObject;
      limit: number;
      skip: number;
      props: JSONObject;
    };

    expect(deleteBy.query["projectId"]).toBe(PROJECT_ID);
    expect(idsOfCondition(deleteBy.query["_id"])).toHaveLength(1);
    expect(deleteBy.limit).toBe(1);
    expect(deleteBy.skip).toBe(0);
    expect(deleteBy.props).toEqual({ isRoot: true });
    expect(
      table
        .filter((row: DataStoreAccess) => {
          return row.isSeenInTraces;
        })
        .map((row: DataStoreAccess): string => {
          return row.dataStoreId!.toString();
        }),
    ).toEqual([OTHER_STORE_ID.toString()]);
    expect(table).toContain(cloud);
  });

  test("a service that starts calling a store is added, and one that stops is taken away, the rest untouched (#12492)", async () => {
    await sync(usesOf(3));
    clearWrites();

    const kept: Array<TracedUse> = usesOf(3).slice(0, 2);
    const newcomer: TracedUse = use({
      dataStoreId: OTHER_STORE_ID,
      serviceName: "billing",
      serviceId: ObjectID.generate(),
    });

    await sync([...kept, newcomer], later(10));

    expect(createSpy).toHaveBeenCalledTimes(1);
    expect(
      (createSpy.mock.calls[0]![0] as { items: Array<DataStoreAccess> }).items,
    ).toHaveLength(1);
    expect(deleteSpy).toHaveBeenCalledTimes(1);
    expect(updateSpy).not.toHaveBeenCalled();
    expect(usedSpy).not.toHaveBeenCalled();
    expect(seenSpy).not.toHaveBeenCalled();
    expect(
      table
        .map((row: DataStoreAccess): string => {
          return row.principalName || "";
        })
        .sort(),
    ).toEqual(["billing", "service-0", "service-1"]);
  });

  test("new entries are made a statement for each 500, and gone ones removed a statement for each 1,000 (#12492)", async () => {
    expect(TRACED_ACCESS_CREATE_BATCH_SIZE).toBe(500);
    expect(ACCESS_REVOKE_BATCH_SIZE).toBe(1000);

    await sync(usesOf(1_200));

    expect(
      createSpy.mock.calls.map((call: Array<unknown>): number => {
        return (call[0] as { items: Array<DataStoreAccess> }).items.length;
      }),
    ).toEqual([500, 500, 200]);
    expect(table).toHaveLength(1_200);

    // No service calls any of them now.
    await sync([], later(10));

    expect(
      deleteSpy.mock.calls.map((call: Array<unknown>): Array<number> => {
        const deleteBy: { query: JSONObject; limit: number } = call[0] as {
          query: JSONObject;
          limit: number;
        };

        return [idsOfCondition(deleteBy.query["_id"]).length, deleteBy.limit];
      }),
    ).toEqual([
      [1_000, 1_000],
      [200, 200],
    ]);
    expect(table).toEqual([]);
  });

  test("an entry that cannot be written is logged, and the others are", async () => {
    failingStores.add(STORE_ID.toString());

    await sync([use(), use({ dataStoreId: OTHER_STORE_ID })]);

    expect(errorSpy).toHaveBeenCalledWith(
      `DataSecurity: could not record checkout using store ${STORE_ID.toString()}:`,
    );
    expect(table).toHaveLength(1);
    expect(table[0]!.dataStoreId!.toString()).toBe(OTHER_STORE_ID.toString());
    // The pair together, then each alone.
    expect(createSpy).toHaveBeenCalledTimes(3);
  });

  test("an entry that cannot be written alone is tried once, and logged", async () => {
    failingStores.add(STORE_ID.toString());

    await sync([use()]);

    expect(createSpy).toHaveBeenCalledTimes(1);
    expect(errorSpy).toHaveBeenCalledWith(
      `DataSecurity: could not record checkout using store ${STORE_ID.toString()}:`,
    );
    expect(table).toEqual([]);
  });

  test("a bulk write that fails is logged, and the rest is still written", async () => {
    await sync([use(), use({ dataStoreId: OTHER_STORE_ID })]);
    usedSpy.mockRejectedValueOnce(new Error("Postgres went away"));

    const at: Date = later(120);

    await sync(
      [
        use({ seenAt: later(90, SEEN) }),
        use({ dataStoreId: OTHER_STORE_ID, seenAt: later(90, SEEN) }),
        use({ dataStoreId: ObjectID.generate() }),
      ],
      at,
    );

    expect(errorSpy).toHaveBeenCalledWith(
      `DataSecurity: could not record when the services of project ${PROJECT_ID.toString()} last used their stores:`,
    );
    expect(table).toHaveLength(3);
  });

  test("every column an entry writes is a column of DataStoreAccess", async () => {
    const columns: Set<string> = new Set(
      Object.keys(getTableColumns(new DataStoreAccess())),
    );

    await sync([use()]);
    await sync(
      [use({ serviceName: "checkout-v2", seenAt: later(90, SEEN) })],
      later(120),
    );

    expect(updateSpy).toHaveBeenCalledTimes(1);

    for (const column of Object.keys(
      (updateSpy.mock.calls[0]![0] as { data: JSONObject }).data,
    )) {
      expect([column, columns.has(column)]).toEqual([column, true]);
    }

    for (const column of [
      ...Object.keys(ACCESS_COMPARE_SELECT),
      "projectId",
      "firstSeenAt",
    ]) {
      expect([column, columns.has(column)]).toEqual([column, true]);
    }
  });
});

describe("planTracedAccessWrites (#12492)", () => {
  function row(data: {
    use: TracedUse;
    lastUsedAt?: Date | undefined;
    lastSeenAt?: Date | undefined;
    principalName?: string | undefined;
  }): DataStoreAccess {
    const entry: DataStoreAccessEntry = tracedAccessEntry(data.use);
    const access: DataStoreAccess = new DataStoreAccess(ObjectID.generate());

    access.dataStoreId = data.use.dataStoreId;
    access.accessKey = getDataStoreAccessKey(entry);
    access.principal = entry.principal;
    access.principalName = data.principalName ?? entry.principalName ?? "";
    access.principalType = entry.principalType;
    access.accessLevel = entry.accessLevel;
    access.grantedVia = entry.grantedVia;
    access.isExternal = false;
    access.isPublic = false;
    access.isSeenInTraces = true;
    access.lastUsedAt = data.lastUsedAt ?? SEEN;
    access.lastSeenAt = data.lastSeenAt ?? NOW;

    return access;
  }

  test("each entry is updated, used again, marked seen, made or removed, by what changed", () => {
    const uses: Array<TracedUse> = usesOf(6);
    const renamed: DataStoreAccess = row({
      use: uses[0]!,
      principalName: "old-name",
    });
    const usedAgain: DataStoreAccess = row({
      use: uses[1]!,
      lastUsedAt: later(-60, SEEN),
    });
    const usedWithinTheHour: DataStoreAccess = row({
      use: uses[2]!,
      lastUsedAt: later(-59, SEEN),
    });
    const notSeenLately: DataStoreAccess = row({
      use: uses[3]!,
      lastSeenAt: later(-ACCESS_SEEN_REFRESH_IN_MS / MINUTE_IN_MS - 1),
    });
    const gone: DataStoreAccess = row({ use: use() });
    const writes: TracedAccessWrites = planTracedAccessWrites({
      projectId: PROJECT_ID,
      uses: uses.slice(0, 5),
      current: [renamed, usedAgain, usedWithinTheHour, notSeenLately, gone],
      now: NOW,
      notSeenSince: later(-ACCESS_SEEN_REFRESH_IN_MS / MINUTE_IN_MS),
    });

    expect(
      writes.updates.map(
        (update: { id: ObjectID; columns: JSONObject }): unknown => {
          return [update.id, update.columns];
        },
      ),
    ).toEqual([[renamed.id, { principalName: "service-0", lastSeenAt: NOW }]]);
    expect(writes.usedAgain).toEqual([{ id: usedAgain.id, lastUsedAt: SEEN }]);
    expect(writes.seen).toEqual([notSeenLately.id]);
    expect(writes.removed).toEqual([gone.id]);
    expect(writes.creates).toHaveLength(1);
    expect(writes.creates[0]!.principalName).toBe("service-4");
    expect(writes.creates[0]!.lastSeenAt).toEqual(NOW);
    expect(writes.creates[0]!.firstSeenAt).toEqual(NOW);
  });

  test("at most MAX_TRACED_ACCESS_ENTRIES services are kept", () => {
    const writes: TracedAccessWrites = planTracedAccessWrites({
      projectId: PROJECT_ID,
      uses: usesOf(MAX_TRACED_ACCESS_ENTRIES + 5),
      current: [],
      now: NOW,
      notSeenSince: NOW,
    });

    expect(writes.creates).toHaveLength(MAX_TRACED_ACCESS_ENTRIES);
  });
});
