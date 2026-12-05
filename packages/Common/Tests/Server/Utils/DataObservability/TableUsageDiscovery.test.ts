import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import ObjectID from "../../../../Types/ObjectID";
import OneUptimeDate from "../../../../Types/Date";
import { JSONObject } from "../../../../Types/JSON";
import { DataAssetAccessKind } from "../../../../Types/DataObservability/DataAssetUsage";
import { DataStoreKind } from "../../../../Types/DataSecurity/DataStoreKind";
import { DATABASE_SYSTEM_ATTRIBUTES } from "../../../../Types/DatabaseServer/DatabaseTelemetryResolver";
import DataAsset from "../../../../Models/DatabaseModels/DataAsset";
import DataAssetUsage from "../../../../Models/DatabaseModels/DataAssetUsage";
import DataStore from "../../../../Models/DatabaseModels/DataStore";
import Service from "../../../../Models/DatabaseModels/Service";
import DataAssetService from "../../../../Server/Services/DataAssetService";
import DataAssetUsageService from "../../../../Server/Services/DataAssetUsageService";
import DataStoreService from "../../../../Server/Services/DataStoreService";
import ServiceService from "../../../../Server/Services/ServiceService";
import SpanService from "../../../../Server/Services/SpanService";
import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import logger from "../../../../Server/Utils/Logger";
import TableUsageDiscovery, {
  addUsageMatch,
  buildTableUsageEndpointsStatement,
  buildTableUsageStatement,
  getTableUsageSliceKey,
  getTableUsageWindow,
  getUsageKey,
  isEndpointsRun,
  MAX_KEPT_SLICE_LENGTH,
  MAX_USAGES_PER_PROJECT,
  readClickhouseDate,
  readKeptTableUsageSlice,
  readSpanTableUsageRow,
  TABLE_USAGE_SLICE_IN_MINUTES,
  TABLE_USAGE_SLICE_KEPT_FOR_SECONDS,
  TABLE_USAGE_SLICE_LAG_IN_MINUTES,
  TABLE_USAGE_WINDOW_IN_MINUTES,
  TableUsageSlice,
  TableUsageWindow,
  USAGE_UPSERT_SQL,
  USAGE_WRITE_BATCH_SIZE,
  UsageDraft,
} from "../../../../Server/Utils/DataObservability/TableUsageDiscovery";
import {
  SpanTableUsageRow,
  TableUsageMatch,
} from "../../../../Server/Utils/DataObservability/TableUsageMatching";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";

/*
 * Discovery reads a project's database spans once per run and keeps one
 * row per table, service and way. The read and the folding of its rows are
 * pinned here; matching a row to a table is TableUsageMatching's.
 */

const SERVICE_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";

function row(overrides: Partial<SpanTableUsageRow> = {}): SpanTableUsageRow {
  return {
    serviceId: SERVICE_ID,
    dbSystem: "postgresql",
    dbNamespace: "orders",
    serverAddress: "orders-db",
    collection: "orders",
    operation: "INSERT",
    callCount: 10,
    errorCount: 1,
    lastSeenAt: new Date("2026-11-03T12:00:00.000Z"),
    ...overrides,
  };
}

// The usage rows a write statement sends, read back from its parameters (#12364).
function usagesSent(
  sql: string,
  parameters: Array<unknown>,
): Array<DataAssetUsage> {
  if (sql !== USAGE_UPSERT_SQL) {
    return [];
  }

  function column(index: number): Array<unknown> {
    return parameters[index] as Array<unknown>;
  }

  return column(1).map((dataAssetId: unknown, row: number): DataAssetUsage => {
    const usage: DataAssetUsage = new DataAssetUsage();
    const endpoints: unknown = column(12)[row];

    usage.projectId = new ObjectID(String(parameters[0]));
    usage.dataAssetId = new ObjectID(String(dataAssetId));
    usage.dataStoreId = new ObjectID(String(column(2)[row]));
    usage.serviceId = new ObjectID(String(column(3)[row]));
    usage.serviceName = String(column(4)[row]);
    usage.accessKind = column(5)[row] as DataAssetAccessKind;
    usage.usageKey = String(column(6)[row]);
    usage.operations = JSON.parse(String(column(7)[row])) as Array<string>;
    usage.callCount = column(8)[row] as number;
    usage.errorCount = column(9)[row] as number;
    usage.lastSeenAt = new Date(String(column(10)[row]));
    usage.isAiApp = column(11)[row] as boolean;

    if (typeof endpoints === "string") {
      usage.endpoints = JSON.parse(endpoints) as Array<string>;
    }

    return usage;
  });
}

function match(overrides: Partial<TableUsageMatch> = {}): TableUsageMatch {
  return {
    asset: {
      dataAssetId: "asset-orders",
      dataStoreId: "store-orders",
      schemaName: "public",
      name: "orders",
    },
    accessKind: DataAssetAccessKind.Write,
    operation: "INSERT",
    ...overrides,
  };
}

describe("buildTableUsageStatement", () => {
  test("reads one project's client spans to a database, in the window, grouped", () => {
    const projectId: ObjectID = ObjectID.generate();
    const statement: Statement = buildTableUsageStatement({
      projectId,
      since: new Date("2026-11-03T11:00:00.000Z"),
      until: new Date("2026-11-03T12:00:00.000Z"),
    });
    const sql: string = statement.query;

    expect(sql).toContain("attributes['db.collection.name']");
    expect(sql).toContain("attributes['db.sql.table']");
    expect(sql).toContain("attributes['db.operation.name']");
    expect(sql).toContain("attributes['db.namespace']");
    expect(sql).toContain(
      "GROUP BY serviceId, dbSystem, dbNamespace, serverAddress, collection, operation",
    );
    expect(sql).toContain("WHERE dbSystem != '' AND collection != ''");
    // Values travel as parameters, never in the text.
    expect(sql).not.toContain(projectId.toString());
    expect(Object.values(statement.query_params)).toContain(
      projectId.toString(),
    );
    expect(Object.values(statement.query_params)).toContain("SPAN_KIND_CLIENT");
  });
});

describe("readSpanTableUsageRow", () => {
  test("a row ClickHouse hands back, read as numbers and a date", () => {
    expect(
      readSpanTableUsageRow({
        serviceId: SERVICE_ID,
        dbSystem: "postgresql",
        dbNamespace: "orders",
        serverAddress: "orders-db",
        collection: "public.orders",
        operation: "SELECT",
        callCount: "42",
        errorCount: "2",
        lastSeenAt: "2026-11-03 11:59:58.123456",
      }),
    ).toEqual({
      serviceId: SERVICE_ID,
      dbSystem: "postgresql",
      dbNamespace: "orders",
      serverAddress: "orders-db",
      collection: "public.orders",
      operation: "SELECT",
      callCount: 42,
      errorCount: 2,
      lastSeenAt: new Date("2026-11-03T11:59:58.123Z"),
    });
  });

  test("a row with no service or no time is dropped", () => {
    expect(
      readSpanTableUsageRow({
        serviceId: "",
        lastSeenAt: "2026-11-03 12:00:00",
      }),
    ).toBe(null);
    expect(
      readSpanTableUsageRow({ serviceId: SERVICE_ID, lastSeenAt: "" }),
    ).toBe(null);
  });

  test("ClickHouse dates are UTC", () => {
    expect(readClickhouseDate("2026-11-03 12:00:00")?.toISOString()).toBe(
      "2026-11-03T12:00:00.000Z",
    );
    expect(readClickhouseDate("not a date")).toBe(null);
    expect(readClickhouseDate(null)).toBe(null);
  });
});

describe("addUsageMatch", () => {
  test("groups of one table, service and way fold into one, operations kept once", () => {
    const drafts: Map<string, UsageDraft> = new Map();

    addUsageMatch({ drafts, row: row(), match: match() });
    addUsageMatch({
      drafts,
      row: row({
        operation: "UPDATE",
        callCount: 5,
        errorCount: 0,
        lastSeenAt: new Date("2026-11-03T12:05:00.000Z"),
      }),
      match: match({ operation: "UPDATE" }),
    });
    addUsageMatch({ drafts, row: row({ callCount: 1 }), match: match() });

    expect(Array.from(drafts.values())).toEqual([
      {
        dataAssetId: "asset-orders",
        dataStoreId: "store-orders",
        serviceId: SERVICE_ID,
        accessKind: DataAssetAccessKind.Write,
        operations: ["INSERT", "UPDATE"],
        callCount: 16,
        errorCount: 2,
        lastSeenAt: new Date("2026-11-03T12:05:00.000Z"),
      },
    ]);
  });

  test("reading and writing the same table are two rows", () => {
    const drafts: Map<string, UsageDraft> = new Map();

    addUsageMatch({ drafts, row: row(), match: match() });
    addUsageMatch({
      drafts,
      row: row({ operation: "SELECT" }),
      match: match({
        accessKind: DataAssetAccessKind.Read,
        operation: "SELECT",
      }),
    });

    expect(drafts.size).toBe(2);
  });

  test("the key names the service and the way", () => {
    expect(
      getUsageKey({
        serviceId: SERVICE_ID,
        accessKind: DataAssetAccessKind.Read,
      }),
    ).toBe(`${SERVICE_ID}:Read`);
  });
});

// The key lists the statement's index hints name, in order.
function keysAskedFor(statement: Statement): Array<unknown> {
  return Array.from(
    statement.query.matchAll(
      /indexHint\(hasAny\(attributeKeys, \{(p\d+):Array\(String\)\}\)\)/g,
    ),
    (found: RegExpMatchArray): unknown => {
      return statement.query_params[found[1]!];
    },
  );
}

/*
 * #12348: a span's attributes['x'] decodes its whole attribute map. Only a
 * span that names a database system can be a call to a table, and only a
 * server span with a route names an endpoint, so the reads ask for those by
 * key: the index over the attribute keys skips the granules with none.
 */
describe("the reads ask only for the spans they can use", () => {
  const window: { projectId: ObjectID; since: Date; until: Date } = {
    projectId: ObjectID.generate(),
    since: new Date("2026-11-03T11:00:00.000Z"),
    until: new Date("2026-11-03T11:15:00.000Z"),
  };

  test("the table usage read: spans naming a database system", () => {
    const statement: Statement = buildTableUsageStatement(window);

    expect(keysAskedFor(statement)).toEqual([[...DATABASE_SYSTEM_ATTRIBUTES]]);
    // dbSystem is read from these keys and no other: a span with neither is dropped anyway.
    expect(statement.query).toContain(
      "lower(multiIf(attributes['db.system.name'] != '', attributes['db.system.name'], attributes['db.system'])) AS dbSystem",
    );
    expect(statement.query).toContain("WHERE dbSystem != ''");
  });

  test("the endpoints read: calls naming a database system, server spans with a route", () => {
    const statement: Statement = buildTableUsageEndpointsStatement(window);
    const [calls, servers] = statement.query.split("ANY INNER JOIN") as [
      string,
      string,
    ];

    expect(keysAskedFor(statement)).toEqual([
      [...DATABASE_SYSTEM_ATTRIBUTES],
      ["http.route"],
    ]);
    expect(calls).toContain("indexHint(hasAny(attributeKeys");
    expect(servers).toContain("indexHint(hasAny(attributeKeys");
    expect(servers).toContain("attributes['http.route'] != ''");
  });

  /*
   * The hints narrow the granules read, never the rows: each read still
   * tests the attribute itself, so it finds what it found without them.
   */
  test("every read still tests the attributes it names", () => {
    expect(buildTableUsageStatement(window).query).toContain(
      "WHERE dbSystem != '' AND collection != ''",
    );
    expect(buildTableUsageEndpointsStatement(window).query).toContain(
      "WHERE c.dbSystem != '' AND c.collection != ''",
    );
  });

  /*
   * A span's name is Nullable(String), and ClickHouse before 26.7 refuses
   * splitByChar over one ("Nested type Array(String) cannot be inside
   * Nullable type"): every read of the table usage failed there.
   */
  test("the span's name is split as text, which every ClickHouse version takes", () => {
    for (const statement of [
      buildTableUsageStatement(window),
      buildTableUsageEndpointsStatement(window),
    ]) {
      expect(statement.query).not.toMatch(/splitByChar\(' ', name\)/);
      expect(statement.query).not.toMatch(/match\(name,/);
      expect(statement.query).toContain(
        "splitByChar(' ', ifNull(name, ''))[2]",
      );
      expect(statement.query).toContain(
        "splitByChar(' ', ifNull(name, ''))[1]",
      );
    }
  });
});

describe("getTableUsageWindow", () => {
  function slicesOf(window: TableUsageWindow): Array<Array<string>> {
    return window.slices.map((slice: TableUsageSlice): Array<string> => {
      return [slice.since.toISOString(), slice.until.toISOString()];
    });
  }

  test("the hour of the four quarters on the clock that ended at least the lag ago", () => {
    const window: TableUsageWindow = getTableUsageWindow(
      new Date("2026-11-03T12:08:54.000Z"),
    );

    expect(window.since.toISOString()).toBe("2026-11-03T11:00:00.000Z");
    expect(window.until.toISOString()).toBe("2026-11-03T12:00:00.000Z");
    expect(slicesOf(window)).toEqual([
      ["2026-11-03T11:00:00.000Z", "2026-11-03T11:15:00.000Z"],
      ["2026-11-03T11:15:00.000Z", "2026-11-03T11:30:00.000Z"],
      ["2026-11-03T11:30:00.000Z", "2026-11-03T11:45:00.000Z"],
      ["2026-11-03T11:45:00.000Z", "2026-11-03T12:00:00.000Z"],
    ]);
  });

  test("a quarter that ended less than the lag ago is left to the next run", () => {
    expect(
      getTableUsageWindow(
        new Date("2026-11-03T12:04:59.999Z"),
      ).until.toISOString(),
    ).toBe("2026-11-03T11:45:00.000Z");
    expect(
      getTableUsageWindow(
        new Date(Date.UTC(2026, 10, 3, 12, TABLE_USAGE_SLICE_LAG_IN_MINUTES)),
      ).until.toISOString(),
    ).toBe("2026-11-03T12:00:00.000Z");
  });

  test("the quarters tile the hour end to end, and every run of a quarter hour counts the same hour", () => {
    for (let second: number = 0; second < 3 * 60 * 60; second += 37) {
      const now: Date = new Date(Date.UTC(2026, 10, 3, 12, 0, second));
      const window: TableUsageWindow = getTableUsageWindow(now);

      expect(window.until.getTime() - window.since.getTime()).toBe(
        TABLE_USAGE_WINDOW_IN_MINUTES * 60_000,
      );
      expect(window.slices).toHaveLength(
        TABLE_USAGE_WINDOW_IN_MINUTES / TABLE_USAGE_SLICE_IN_MINUTES,
      );
      expect(window.slices[0]!.since).toEqual(window.since);
      expect(window.slices[window.slices.length - 1]!.until).toEqual(
        window.until,
      );

      for (const [index, slice] of window.slices.entries()) {
        expect(slice.until.getTime() - slice.since.getTime()).toBe(
          TABLE_USAGE_SLICE_IN_MINUTES * 60_000,
        );
        expect(
          slice.since.getTime() % (TABLE_USAGE_SLICE_IN_MINUTES * 60_000),
        ).toBe(0);

        if (index > 0) {
          expect(slice.since).toEqual(window.slices[index - 1]!.until);
        }
      }

      // Ended at least the lag ago, and the newest quarter that did.
      const lagAgo: number =
        now.getTime() - TABLE_USAGE_SLICE_LAG_IN_MINUTES * 60_000;

      expect(window.until.getTime()).toBeLessThanOrEqual(lagAgo);
      expect(
        window.until.getTime() + TABLE_USAGE_SLICE_IN_MINUTES * 60_000,
      ).toBeGreaterThan(lagAgo);
    }
  });

  test("one run an hour reads the endpoints, wherever in the quarter hour the cron starts", () => {
    for (let phase: number = 0; phase < 15 * 60; phase += 13) {
      const endpointRuns: Array<Date> = [];

      // Two hours of runs, one every quarter hour, `phase` seconds in.
      for (let quarter: number = 0; quarter < 8; quarter++) {
        const now: Date = new Date(
          Date.UTC(2026, 10, 3, 12, quarter * 15, phase),
        );

        if (isEndpointsRun(getTableUsageWindow(now))) {
          endpointRuns.push(now);
        }
      }

      expect(endpointRuns).toHaveLength(2);
      expect(endpointRuns[1]!.getTime() - endpointRuns[0]!.getTime()).toBe(
        60 * 60_000,
      );
    }
  });

  test("a run that starts late still reads the endpoints of its hour", () => {
    /*
     * This cron starts 8 minutes 54 seconds into each quarter hour
     * (staggered): "a run in the first ten minutes of the hour" missed the
     * hour's endpoints whenever its run started 67 seconds late.
     */
    for (let late: number = 0; late < 11 * 60; late += 10) {
      expect(
        isEndpointsRun(
          getTableUsageWindow(
            new Date(Date.UTC(2026, 10, 3, 13, 8, 54 + late)),
          ),
        ),
      ).toBe(true);
    }
  });

  test("a quarter is kept for as long as any run counts it, and a late run", () => {
    const slice: TableUsageSlice = {
      since: new Date("2026-11-03T11:00:00.000Z"),
      until: new Date("2026-11-03T11:15:00.000Z"),
    };
    const counting: Array<number> = [];

    for (let minute: number = 0; minute < 3 * 60; minute++) {
      const now: Date = new Date(slice.since.getTime() + minute * 60_000);
      const window: TableUsageWindow = getTableUsageWindow(now);

      if (
        window.slices.some((counted: TableUsageSlice): boolean => {
          return counted.since.getTime() === slice.since.getTime();
        })
      ) {
        counting.push(minute);
      }
    }

    const firstRead: number = counting[0]!;
    const lastCount: number = counting[counting.length - 1]!;

    expect(firstRead).toBe(
      TABLE_USAGE_SLICE_IN_MINUTES + TABLE_USAGE_SLICE_LAG_IN_MINUTES,
    );
    // Kept from the first run that reads it past the last run that counts it.
    expect(TABLE_USAGE_SLICE_KEPT_FOR_SECONDS / 60).toBeGreaterThan(
      lastCount - firstRead,
    );
  });
});

describe("readKeptTableUsageSlice", () => {
  test("a quarter kept as JSON is its groups; anything else is not kept", () => {
    expect(readKeptTableUsageSlice('[{"serviceId":"a"}]')).toEqual([
      { serviceId: "a" },
    ]);
    expect(readKeptTableUsageSlice("[]")).toEqual([]);
    expect(readKeptTableUsageSlice(null)).toBe(null);
    expect(readKeptTableUsageSlice(undefined)).toBe(null);
    expect(readKeptTableUsageSlice("")).toBe(null);
    expect(readKeptTableUsageSlice("[{")).toBe(null);
    expect(readKeptTableUsageSlice('{"serviceId":"a"}')).toBe(null);
  });
});

/*
 * #12348: every run read the last hour, so each span four times. Now a run
 * reads the quarter that ended last and takes the three before it as the
 * runs before kept them. Each run's counts must still be the hour's: the
 * calls of its four quarters added up, its last call the latest of them.
 */
describe("discoverProject: the hour, a quarter at a time", () => {
  const PROJECT_ID: ObjectID = ObjectID.generate();
  const STORE_ID: ObjectID = ObjectID.generate();
  const ASSET_ID: ObjectID = ObjectID.generate();
  const QUARTER_IN_MS: number = 15 * 60_000;
  // A date as a statement sends it.
  const CLICKHOUSE_DATE: RegExp = /^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}$/;

  interface Read {
    kind: string;
    since: string;
    until: string;
  }

  let kept: Map<string, string>;
  let reads: Array<Read>;
  let made: Array<DataAssetUsage>;
  let failToKeep: boolean;

  // The calls to the orders table in the quarter starting at `since`: a few, never the same as the quarter before.
  function callsIn(since: Date): number {
    return (since.getTime() / QUARTER_IN_MS) % 97;
  }

  // The project's span groups of a quarter, as ClickHouse hands them back.
  function groupsOf(since: Date): Array<JSONObject> {
    const calls: number = callsIn(since);

    if (calls === 0) {
      return [];
    }

    return [
      {
        serviceId: SERVICE_ID,
        dbSystem: "postgresql",
        dbNamespace: "shop",
        serverAddress: "db",
        collection: "orders",
        operation: "SELECT",
        callCount: String(calls),
        errorCount: String(calls % 3),
        lastSeenAt: OneUptimeDate.toClickhouseDateTime(
          new Date(since.getTime() + (calls % 15) * 60_000),
        ),
      },
      // A call to a table the project does not watch: read, kept, never counted.
      {
        serviceId: SERVICE_ID,
        dbSystem: "postgresql",
        dbNamespace: "shop",
        serverAddress: "db",
        collection: "not_watched",
        operation: "SELECT",
        callCount: "1000",
        errorCount: "0",
        lastSeenAt: OneUptimeDate.toClickhouseDateTime(since),
      },
    ];
  }

  // What the read of the whole hour counted: the calls of its four quarters.
  function hourOf(window: TableUsageWindow): {
    callCount: number;
    errorCount: number;
    lastSeenAt: Date;
  } {
    let callCount: number = 0;
    let errorCount: number = 0;
    let lastSeenAt: Date = new Date(0);

    for (const slice of window.slices) {
      for (const group of groupsOf(slice.since)) {
        if (group["collection"] !== "orders") {
          continue;
        }

        callCount += Number(group["callCount"]);
        errorCount += Number(group["errorCount"]);

        const at: Date = readClickhouseDate(group["lastSeenAt"])!;

        if (at > lastSeenAt) {
          lastSeenAt = at;
        }
      }
    }

    return { callCount, errorCount, lastSeenAt };
  }

  // The window a statement reads: its first two dates.
  function windowOf(statement: Statement): { since: string; until: string } {
    const dates: Array<string> = Object.values(statement.query_params).filter(
      (value: unknown): value is string => {
        return typeof value === "string" && CLICKHOUSE_DATE.test(value);
      },
    );

    return { since: dates[0]!, until: dates[1]! };
  }

  function usageReads(): Array<Read> {
    return reads.filter((read: Read): boolean => {
      return read.kind === "usage";
    });
  }

  beforeEach(() => {
    kept = new Map();
    reads = [];
    made = [];
    failToKeep = false;

    jest.spyOn(logger, "debug").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(DataStoreService, "findBy").mockImplementation((async () => {
      const store: DataStore = new DataStore(STORE_ID);
      store.kind = DataStoreKind.PostgreSql;
      store.tableHealthTarget = { databaseName: "shop", host: "db" };

      return [store];
    }) as never);
    jest.spyOn(DataAssetService, "findBy").mockImplementation((async (data: {
      query: JSONObject;
    }) => {
      // A read noted on the table (noteReads) is not what is tested here.
      if (data.query["_id"]) {
        return [];
      }

      const asset: DataAsset = new DataAsset(ASSET_ID);
      asset.dataStoreId = STORE_ID;
      asset.schemaName = "public";
      asset.name = "orders";

      return [asset];
    }) as never);
    jest.spyOn(ServiceService, "findBy").mockImplementation((async () => {
      const service: Service = new Service(new ObjectID(SERVICE_ID));
      service.name = "checkout";

      return [service];
    }) as never);
    jest
      .spyOn(DataAssetUsageService, "findBy")
      .mockImplementation((async () => {
        return [];
      }) as never);
    jest.spyOn(DataAssetUsageService, "getRepository").mockReturnValue({
      manager: {
        query: async (sql: string, parameters: Array<unknown>) => {
          made.push(...usagesSent(sql, parameters));

          return [];
        },
      },
    } as never);
    jest
      .spyOn(DataAssetUsageService, "deleteBy")
      .mockImplementation((async () => {
        return 0;
      }) as never);
    jest.spyOn(SpanService, "executeQuery").mockImplementation((async (
      statement: Statement,
    ) => {
      const read: { since: string; until: string } = windowOf(statement);
      let kind: string = "usage";
      let data: Array<JSONObject> = [];

      if (statement.query.includes("isLlmSpan")) {
        kind = "ai";
      } else if (statement.query.includes("ANY INNER JOIN")) {
        kind = "endpoints";
      } else {
        data = groupsOf(readClickhouseDate(read.since)!);
      }

      reads.push({ kind, ...read });

      return {
        json: async () => {
          return { data };
        },
      };
    }) as never);
    jest
      .spyOn(GlobalCache, "getStrings")
      .mockImplementation(async (_namespace: string, keys: Array<string>) => {
        return keys.map((key: string): string | null => {
          return kept.get(key) ?? null;
        });
      });
    jest
      .spyOn(GlobalCache, "setString")
      .mockImplementation(
        async (_namespace: string, key: string, value: string) => {
          if (failToKeep) {
            throw new Error("Cache is not connected");
          }

          kept.set(key, value);
        },
      );
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  async function runAt(now: Date): Promise<DataAssetUsage> {
    made = [];
    await TableUsageDiscovery.discoverProject({ projectId: PROJECT_ID, now });

    expect(made).toHaveLength(1);

    return made[0]!;
  }

  test("the first run reads the hour's four quarters; every run after, the one quarter that ended", async () => {
    await runAt(new Date("2026-11-03T12:08:54.000Z"));

    expect(usageReads()).toEqual([
      {
        kind: "usage",
        since: "2026-11-03 11:00:00",
        until: "2026-11-03 11:15:00",
      },
      {
        kind: "usage",
        since: "2026-11-03 11:15:00",
        until: "2026-11-03 11:30:00",
      },
      {
        kind: "usage",
        since: "2026-11-03 11:30:00",
        until: "2026-11-03 11:45:00",
      },
      {
        kind: "usage",
        since: "2026-11-03 11:45:00",
        until: "2026-11-03 12:00:00",
      },
    ]);

    for (const at of [
      "2026-11-03T12:23:54.000Z",
      "2026-11-03T12:38:54.000Z",
      "2026-11-03T12:53:54.000Z",
      "2026-11-03T13:08:54.000Z",
    ]) {
      reads = [];
      await runAt(new Date(at));

      expect(usageReads()).toEqual([
        {
          kind: "usage",
          since: OneUptimeDate.toClickhouseDateTime(
            new Date(
              getTableUsageWindow(new Date(at)).until.getTime() - QUARTER_IN_MS,
            ),
          ),
          until: OneUptimeDate.toClickhouseDateTime(
            getTableUsageWindow(new Date(at)).until,
          ),
        },
      ]);
    }
  });

  test("each run counts its hour as one read of the whole hour did: calls and errors added up, the latest call", async () => {
    // Three hours of runs, every quarter hour, some a minute or two late.
    for (let quarter: number = 0; quarter < 12; quarter++) {
      const now: Date = new Date(
        Date.UTC(
          2026,
          10,
          3,
          12,
          quarter * 15 + 8,
          quarter % 4 === 1 ? 54 + 90 : 54,
        ),
      );
      const usage: DataAssetUsage = await runAt(now);
      const hour: { callCount: number; errorCount: number; lastSeenAt: Date } =
        hourOf(getTableUsageWindow(now));

      expect(hour.callCount).toBeGreaterThan(0);
      expect(usage.callCount).toBe(hour.callCount);
      expect(usage.errorCount).toBe(hour.errorCount);
      expect(usage.lastSeenAt).toEqual(hour.lastSeenAt);
      expect(usage.dataAssetId?.toString()).toBe(ASSET_ID.toString());
      expect(usage.serviceId?.toString()).toBe(SERVICE_ID);
    }

    // The first run read four quarters, each run after one: no quarter twice.
    expect(usageReads()).toHaveLength(4 + 11);
    expect(
      new Set(
        usageReads().map((read: Read): string => {
          return read.since;
        }),
      ).size,
    ).toBe(usageReads().length);
  });

  test("a second run in the same quarter hour reads nothing again", async () => {
    await runAt(new Date("2026-11-03T12:08:54.000Z"));
    reads = [];

    await runAt(new Date("2026-11-03T12:14:00.000Z"));

    expect(usageReads()).toEqual([]);
  });

  test("with nothing kept - the cache cannot be read - a run reads its hour, as before", async () => {
    await runAt(new Date("2026-11-03T12:08:54.000Z"));
    reads = [];
    jest
      .spyOn(GlobalCache, "getStrings")
      .mockRejectedValue(new Error("Cache is not connected"));

    const now: Date = new Date("2026-11-03T12:23:54.000Z");
    const usage: DataAssetUsage = await runAt(now);

    expect(usageReads()).toHaveLength(4);
    expect(usage.callCount).toBe(hourOf(getTableUsageWindow(now)).callCount);
  });

  test("a quarter that could not be kept is read again by the next run, and counted once", async () => {
    failToKeep = true;
    await runAt(new Date("2026-11-03T12:08:54.000Z"));
    failToKeep = false;
    reads = [];

    const now: Date = new Date("2026-11-03T12:23:54.000Z");
    const usage: DataAssetUsage = await runAt(now);

    expect(usageReads()).toHaveLength(4);
    expect(usage.callCount).toBe(hourOf(getTableUsageWindow(now)).callCount);
  });

  test("a quarter kept as something unreadable is read again", async () => {
    await runAt(new Date("2026-11-03T12:08:54.000Z"));

    for (const key of kept.keys()) {
      kept.set(key, "not json");
    }

    reads = [];
    await runAt(new Date("2026-11-03T12:23:54.000Z"));

    expect(usageReads()).toHaveLength(4);
  });

  test("a quarter with no calls is kept too, and not read again", async () => {
    // A quarter whose calls come to 0 (callsIn) holds no group.
    const quiet: Date = new Date(97 * QUARTER_IN_MS * 20_000);
    const now: Date = new Date(quiet.getTime() + 23 * 60_000);

    expect(groupsOf(quiet)).toEqual([]);

    await runAt(now);
    reads = [];
    await runAt(now);

    expect(usageReads()).toEqual([]);
    expect(
      kept.get(
        getTableUsageSliceKey(PROJECT_ID, {
          since: quiet,
          until: new Date(quiet.getTime() + QUARTER_IN_MS),
        }),
      ),
    ).toBe("[]");
  });

  test("a quarter too big to keep is not kept: read again, never written to the cache", async () => {
    const huge: Array<JSONObject> = [];

    for (
      let index: number = 0;
      huge.length * 200 < MAX_KEPT_SLICE_LENGTH;
      index++
    ) {
      huge.push({
        ...groupsOf(new Date(QUARTER_IN_MS))[1]!,
        collection: `t${index}`,
      });
    }

    jest.spyOn(SpanService, "executeQuery").mockImplementation((async () => {
      return {
        json: async () => {
          return { data: huge };
        },
      };
    }) as never);

    await TableUsageDiscovery.discoverProject({
      projectId: PROJECT_ID,
      now: new Date("2026-11-03T12:23:54.000Z"),
    });

    expect(JSON.stringify(huge).length).toBeGreaterThan(MAX_KEPT_SLICE_LENGTH);
    expect(kept.size).toBe(0);
  });

  test("the endpoints and the services calling a model are read for the same hour, by one run an hour", async () => {
    await runAt(new Date("2026-11-03T12:08:54.000Z"));

    expect(
      reads.filter((read: Read): boolean => {
        return read.kind !== "usage";
      }),
    ).toEqual([
      {
        kind: "ai",
        since: "2026-11-03 11:00:00",
        until: "2026-11-03 12:00:00",
      },
      {
        kind: "endpoints",
        since: "2026-11-03 11:00:00",
        until: "2026-11-03 12:00:00",
      },
    ]);

    for (const at of [
      "2026-11-03T12:23:54.000Z",
      "2026-11-03T12:38:54.000Z",
      "2026-11-03T12:53:54.000Z",
    ]) {
      reads = [];
      await runAt(new Date(at));

      expect(usageReads()).toHaveLength(1);
      expect(reads).toHaveLength(1);
    }

    // Started late, past ten minutes into the hour: the endpoints are still read.
    reads = [];
    await runAt(new Date("2026-11-03T13:11:30.000Z"));

    expect(
      reads.map((read: Read): string => {
        return read.kind;
      }),
    ).toEqual(["usage", "ai", "endpoints"]);
  });
});

describe("discoverProject: a run's usages, a batch a statement (#12364)", () => {
  const PROJECT_ID: ObjectID = ObjectID.generate();
  const STORE_ID: ObjectID = ObjectID.generate();
  // A run whose hour ends on the hour reads the endpoints; one a quarter later does not.
  const ENDPOINTS_RUN: Date = new Date("2026-11-03T12:08:54.000Z");
  const QUARTER_RUN: Date = new Date("2026-11-03T12:23:54.000Z");

  interface Sent {
    sql: string;
    usages: Array<DataAssetUsage>;
  }

  let tableIds: Array<string>;
  let serviceIds: Array<string>;
  // The services that still exist.
  let services: Array<string>;
  // What the hour's span reads hand back.
  let groups: Array<JSONObject>;
  let endpointGroups: Array<JSONObject>;
  let modelCallers: Array<string>;
  // The usages the project keeps.
  let keptUsages: Array<DataAssetUsage>;
  // Every statement the write sent, and the usages of those Postgres took.
  let sent: Array<Sent>;
  let written: Array<DataAssetUsage>;
  let refuses: (usages: Array<DataAssetUsage>) => boolean;
  let errors: Array<string>;
  let reads: { usages: number; services: number };
  let deletes: number;
  let quartersRead: number;

  function project(tables: number, serviceCount: number): void {
    tableIds = Array.from({ length: tables }, (): string => {
      return ObjectID.generate().toString();
    });
    serviceIds = Array.from({ length: serviceCount }, (): string => {
      return ObjectID.generate().toString();
    });
    services = [...serviceIds];
  }

  // A service calling a table, as ClickHouse groups it.
  function call(
    table: number,
    service: number,
    overrides: JSONObject = {},
  ): JSONObject {
    return {
      serviceId: serviceIds[service]!,
      dbSystem: "postgresql",
      dbNamespace: "shop",
      serverAddress: "db",
      collection: `table_${table}`,
      operation: "SELECT",
      callCount: "5",
      errorCount: "1",
      lastSeenAt: "2026-11-03 11:40:00",
      ...overrides,
    };
  }

  function everyCall(): Array<JSONObject> {
    return tableIds.flatMap((_id: string, table: number): Array<JSONObject> => {
      return serviceIds.map((_service: string, service: number): JSONObject => {
        return call(table, service);
      });
    });
  }

  function keptUsage(table: string, service: string): DataAssetUsage {
    const usage: DataAssetUsage = new DataAssetUsage(ObjectID.generate());
    usage.dataAssetId = new ObjectID(table);
    usage.usageKey = getUsageKey({
      serviceId: service,
      accessKind: DataAssetAccessKind.Read,
    });

    return usage;
  }

  // Each usage written: its table, its service, its endpoints and whether it calls a model.
  function writtenUsages(): Array<
    [string, string, Array<string> | null, boolean]
  > {
    return written.map(
      (
        usage: DataAssetUsage,
      ): [string, string, Array<string> | null, boolean] => {
        return [
          usage.dataAssetId!.toString(),
          usage.serviceId!.toString(),
          usage.endpoints ?? null,
          Boolean(usage.isAiApp),
        ];
      },
    );
  }

  beforeEach(() => {
    project(3, 2);
    groups = [];
    endpointGroups = [];
    modelCallers = [];
    keptUsages = [];
    sent = [];
    written = [];
    refuses = (): boolean => {
      return false;
    };
    errors = [];
    reads = { usages: 0, services: 0 };
    deletes = 0;
    quartersRead = 0;

    jest.spyOn(logger, "debug").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(logger, "error").mockImplementation((message: unknown) => {
      errors.push(String(message));

      return undefined;
    });
    jest.spyOn(DataStoreService, "findBy").mockImplementation((async () => {
      const store: DataStore = new DataStore(STORE_ID);
      store.kind = DataStoreKind.PostgreSql;
      store.tableHealthTarget = { databaseName: "shop", host: "db" };

      return [store];
    }) as never);
    jest.spyOn(DataAssetService, "findBy").mockImplementation((async (data: {
      query: JSONObject;
    }) => {
      // A read noted on the table (noteReads) is not what is tested here.
      if (data.query["_id"]) {
        return [];
      }

      return tableIds.map((id: string, table: number): DataAsset => {
        const asset: DataAsset = new DataAsset(new ObjectID(id));
        asset.dataStoreId = STORE_ID;
        asset.schemaName = "public";
        asset.name = `table_${table}`;

        return asset;
      });
    }) as never);
    jest.spyOn(ServiceService, "findBy").mockImplementation((async () => {
      reads.services++;

      return services.map((id: string): Service => {
        const service: Service = new Service(new ObjectID(id));
        service.name = `service-${serviceIds.indexOf(id)}`;

        return service;
      });
    }) as never);
    jest
      .spyOn(DataAssetUsageService, "findBy")
      .mockImplementation((async () => {
        reads.usages++;

        return keptUsages;
      }) as never);
    jest
      .spyOn(DataAssetUsageService, "deleteBy")
      .mockImplementation((async () => {
        deletes++;

        return 0;
      }) as never);
    jest.spyOn(DataAssetUsageService, "getRepository").mockReturnValue({
      manager: {
        query: async (sql: string, parameters: Array<unknown>) => {
          const usages: Array<DataAssetUsage> = usagesSent(sql, parameters);

          sent.push({ sql, usages });

          if (refuses(usages)) {
            throw new Error(
              'insert or update on table "DataAssetUsage" violates foreign key constraint',
            );
          }

          written.push(...usages);

          return [];
        },
      },
    } as never);
    jest.spyOn(SpanService, "executeQuery").mockImplementation((async (
      statement: Statement,
    ) => {
      let data: Array<JSONObject> = [];

      if (statement.query.includes("isLlmSpan")) {
        data = modelCallers.map((serviceId: string): JSONObject => {
          return { serviceId };
        });
      } else if (statement.query.includes("ANY INNER JOIN")) {
        data = endpointGroups;
      } else {
        // The hour's first quarter has the calls; the others none.
        quartersRead++;
        data = quartersRead === 1 ? groups : [];
      }

      return {
        json: async () => {
          return { data };
        },
      };
    }) as never);
    jest
      .spyOn(GlobalCache, "getStrings")
      .mockImplementation(async (_namespace: string, keys: Array<string>) => {
        return keys.map((): null => {
          return null;
        });
      });
    jest.spyOn(GlobalCache, "setString").mockResolvedValue(undefined);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  async function run(now: Date = QUARTER_RUN): Promise<number> {
    quartersRead = 0;
    sent = [];
    written = [];

    return await TableUsageDiscovery.discoverProject({
      projectId: PROJECT_ID,
      now,
    });
  }

  test("the runs pick their hours as these tests need", () => {
    expect(isEndpointsRun(getTableUsageWindow(ENDPOINTS_RUN))).toBe(true);
    expect(isEndpointsRun(getTableUsageWindow(QUARTER_RUN))).toBe(false);
  });

  test("20,000 usages are written in ten statements, and the usage write makes 13 calls in all, where it made one a usage", async () => {
    project(2_000, 10);
    groups = everyCall();

    expect(await run()).toBe(20_000);

    expect(sent).toHaveLength(Math.ceil(20_000 / USAGE_WRITE_BATCH_SIZE));
    expect(
      sent.map((statement: Sent): [boolean, number] => {
        return [statement.sql === USAGE_UPSERT_SQL, statement.usages.length];
      }),
    ).toEqual(
      Array.from({ length: 10 }, (): [boolean, number] => {
        return [true, USAGE_WRITE_BATCH_SIZE];
      }),
    );
    expect(
      new Set(
        written.map((usage: DataAssetUsage): string => {
          return `${usage.dataAssetId!.toString()}:${usage.usageKey}`;
        }),
      ).size,
    ).toBe(20_000);

    // The usages kept, the services' names, the batches and the expiry.
    expect(reads.usages + reads.services + sent.length + deletes).toBe(13);
  });

  test("each usage is sent as its row: the service's name, the way, the operations, the hour's calls and when it last ran", async () => {
    groups = [
      call(1, 0, { callCount: "7", errorCount: "2" }),
      call(1, 0, {
        operation: "INSERT",
        callCount: "3",
        errorCount: "0",
        lastSeenAt: "2026-11-03 11:50:00",
      }),
      call(1, 0, { operation: "UPDATE", callCount: "4", errorCount: "1" }),
    ];

    await run();

    expect(
      written.map((usage: DataAssetUsage): JSONObject => {
        return {
          projectId: usage.projectId!.toString(),
          dataAssetId: usage.dataAssetId!.toString(),
          dataStoreId: usage.dataStoreId!.toString(),
          serviceId: usage.serviceId!.toString(),
          serviceName: usage.serviceName!,
          accessKind: usage.accessKind!,
          usageKey: usage.usageKey!,
          operations: usage.operations!,
          callCount: usage.callCount!,
          errorCount: usage.errorCount!,
          lastSeenAt: usage.lastSeenAt!.toISOString(),
          isAiApp: usage.isAiApp!,
          endpoints: usage.endpoints ?? null,
        };
      }),
    ).toEqual([
      {
        projectId: PROJECT_ID.toString(),
        dataAssetId: tableIds[1]!,
        dataStoreId: STORE_ID.toString(),
        serviceId: serviceIds[0]!,
        serviceName: "service-0",
        accessKind: DataAssetAccessKind.Read,
        usageKey: `${serviceIds[0]}:${DataAssetAccessKind.Read}`,
        operations: ["SELECT"],
        callCount: 7,
        errorCount: 2,
        lastSeenAt: "2026-11-03T11:40:00.000Z",
        isAiApp: false,
        endpoints: null,
      },
      {
        projectId: PROJECT_ID.toString(),
        dataAssetId: tableIds[1]!,
        dataStoreId: STORE_ID.toString(),
        serviceId: serviceIds[0]!,
        serviceName: "service-0",
        accessKind: DataAssetAccessKind.Write,
        usageKey: `${serviceIds[0]}:${DataAssetAccessKind.Write}`,
        operations: ["INSERT", "UPDATE"],
        callCount: 7,
        errorCount: 1,
        lastSeenAt: "2026-11-03T11:50:00.000Z",
        isAiApp: false,
        endpoints: null,
      },
    ]);
  });

  test("a usage the project keeps goes in with the new ones, and new ones stop at the project's cap", async () => {
    project(3, 1);
    groups = everyCall();
    // The second table's usage, and as many others as leave room for one more.
    keptUsages = [
      keptUsage(tableIds[1]!, serviceIds[0]!),
      ...Array.from(
        { length: MAX_USAGES_PER_PROJECT - 2 },
        (): DataAssetUsage => {
          return keptUsage(ObjectID.generate().toString(), serviceIds[0]!);
        },
      ),
    ];

    await run();

    expect(sent).toHaveLength(1);
    expect(
      written.map((usage: DataAssetUsage): string => {
        return usage.dataAssetId!.toString();
      }),
    ).toEqual([tableIds[0], tableIds[1]]);
  });

  test("a service that no longer exists makes no row", async () => {
    groups = everyCall();
    services = [serviceIds[1]!];

    await run();

    expect(
      written.map((usage: DataAssetUsage): string => {
        return usage.serviceId!.toString();
      }),
    ).toEqual([serviceIds[1], serviceIds[1], serviceIds[1]]);
  });

  test("the run that read the endpoints sends them, and a service seen calling a model; a run that did not sends neither, and the row keeps its own", async () => {
    groups = [call(0, 0), call(0, 1), call(1, 1)];
    endpointGroups = [
      { ...call(0, 0), route: "/orders" },
      { ...call(1, 1), route: "/reports" },
      { ...call(1, 1, { callCount: "50" }), route: "/export" },
    ];
    modelCallers = [serviceIds[1]!];

    await run(ENDPOINTS_RUN);

    expect(writtenUsages()).toEqual([
      [tableIds[0], serviceIds[0], ["/orders"], false],
      [tableIds[0], serviceIds[1], null, true],
      [tableIds[1], serviceIds[1], ["/export", "/reports"], true],
    ]);

    await run(QUARTER_RUN);

    expect(writtenUsages()).toEqual([
      [tableIds[0], serviceIds[0], null, false],
      [tableIds[0], serviceIds[1], null, false],
      [tableIds[1], serviceIds[1], null, false],
    ]);
    expect(USAGE_UPSERT_SQL).toContain(
      '"endpoints" = COALESCE(excluded."endpoints", "usage"."endpoints")',
    );
    expect(USAGE_UPSERT_SQL).toContain(
      '"isAiApp" = "usage"."isAiApp" OR excluded."isAiApp"',
    );
  });

  test("a kept usage is written again only when what it shows changed", () => {
    expect(USAGE_UPSERT_SQL).toContain(
      'ON CONFLICT ("dataAssetId", "usageKey") DO UPDATE SET',
    );
    expect(USAGE_UPSERT_SQL.slice(USAGE_UPSERT_SQL.indexOf("WHERE"))).toContain(
      "IS DISTINCT FROM",
    );
  });

  test("a batch Postgres refuses is written again a usage at a time: only the usage it cannot take is lost, and said", async () => {
    project(3, 1);
    groups = everyCall();
    refuses = (usages: Array<DataAssetUsage>): boolean => {
      return usages.some((usage: DataAssetUsage): boolean => {
        return usage.dataAssetId!.toString() === tableIds[1];
      });
    };

    await run();

    expect(
      sent.map((statement: Sent): number => {
        return statement.usages.length;
      }),
    ).toEqual([3, 1, 1, 1]);
    expect(
      written.map((usage: DataAssetUsage): string => {
        return usage.dataAssetId!.toString();
      }),
    ).toEqual([tableIds[0], tableIds[2]]);
    expect(
      errors.filter((message: string): boolean => {
        return message.startsWith("Data Observability:");
      }),
    ).toEqual([
      `Data Observability: could not write 3 table usage(s) of project ${PROJECT_ID.toString()} at once; writing them one at a time.`,
      `Data Observability: could not record a table usage in project ${PROJECT_ID.toString()}`,
    ]);
  });

  test("a write Postgres refuses outright still lets the run expire old usages", async () => {
    groups = everyCall();
    refuses = (): boolean => {
      return true;
    };

    expect(await run()).toBe(6);

    expect(written).toEqual([]);
    expect(deletes).toBe(1);
  });
});
