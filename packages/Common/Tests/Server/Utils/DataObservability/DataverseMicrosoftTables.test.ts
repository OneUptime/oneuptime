import { afterEach, describe, expect, jest, test } from "@jest/globals";
import DataverseApi, {
  DataverseRequestError,
  DataverseTablesRead,
  getTableNamedByDataverseError,
  isOwnCustomDataverseTable,
  selectDataverseTables,
} from "../../../../Server/Utils/DataObservability/DataverseApi";
import {
  collectTableHealth,
  CollectedTable,
  TableHealthCollectOptions,
  TableHealthSnapshot,
  UnwatchedTable,
} from "../../../../Server/Utils/DataObservability/TableHealthCollector";
import DataSourceHttpFetch, {
  DataSourceHttpResponse,
} from "../../../../Server/Utils/DataSource/HttpFetch";
import { SkippedTableRead } from "../../../../Types/DataObservability/SkippedTables";
import { JSONObject } from "../../../../Types/JSON";
import FakeDataverse, {
  FAKE_HOST,
  FAKE_TABLES,
  FakeRequest,
  FakeTable,
  MICROSOFT_SOLUTION_TABLES,
  fakeConnection,
  fakeConnectionString,
  fakeEmpty,
  fakeError,
  fakeJson,
  notValidForRead,
} from "./FakeDataverse";

/*
 * ISSUE #12552: A DATAVERSE ENVIRONMENT'S COLLECTION WATCHED HUNDREDS OF
 * MICROSOFT'S TABLES, AND LOST THE ROW COUNTS OF WHOLE GROUPS OF TABLES.
 *
 * One customer's environment showed "348 tables watched", and "The row
 * counts of 75 tables could not be read (activityfileattachment,
 * activitymonitor, adminsettingsentity, agentactivity, agentfeeditem,
 * ...): Dataverse answered 400 (0x80040203): Entity aiinsightcard is not
 * valid for read.", with fourteen more refused tables skipped. Two causes:
 *
 *  - a custom table was taken for the environment's own unless its prefix
 *    was one of Microsoft's apps' (msdyn_, adx_). Microsoft's own
 *    solutions add hundreds of custom tables with no prefix at all
 *    (aiinsightcard, flowlog), and a table someone makes always has its
 *    publisher's prefix. So every one of them was watched and billed, and
 *    Dataverse refused to count some. Now only a custom table with a
 *    publisher's prefix that is not Microsoft's is watched by default;
 *  - a count Dataverse failed was halved, and when both halves failed the
 *    whole part was left out - fifty tables at once, the core ones among
 *    them. Dataverse's answer names the table it will not count, so a
 *    count is asked again without that one table now: one request a
 *    table, and every other table counted.
 *
 * The tables no longer watched are said as the environment's unwatched
 * tables, so the ones a collection once watched are forgotten, never
 * called dropped (TableHealthIngest). Any of them is watched again once it
 * is named: in the connection's "tables", or on the database's Settings
 * page, which a collection is handed as its watchedTables.
 */

afterEach(() => {
  jest.restoreAllMocks();
});

// The environment of the issue, small: core tables, a table of the customer's own, and Microsoft's.
const ENVIRONMENT: ReadonlyArray<FakeTable> = [
  { logicalName: "account", rows: 100, changedSecondsAgo: 120 },
  { logicalName: "contact", rows: 200, changedSecondsAgo: 300 },
  // A large table of the core ones: its rows must never be left out with a group.
  { logicalName: "incident", rows: 2_500_000, changedSecondsAgo: 30 },
  {
    logicalName: "task",
    tableType: "Activity",
    rows: 900,
    changedSecondsAgo: 60,
  },
  { logicalName: "systemuser", rows: 5, changedSecondsAgo: 30 },
  {
    logicalName: "cr8a3_project",
    isCustomEntity: true,
    rows: 42,
    changedSecondsAgo: 3600,
  },
  {
    logicalName: "cr8a3_projectmember",
    isCustomEntity: true,
    isIntersect: true,
    rows: 9,
  },
  {
    logicalName: "msdyn_workorder",
    isCustomEntity: true,
    rows: 70_000,
    changedSecondsAgo: 90,
  },
  ...MICROSOFT_SOLUTION_TABLES,
];

const WATCHED_BY_DEFAULT: Array<string> = [
  "account",
  "contact",
  "cr8a3_project",
  "incident",
  "task",
];

function isCount(request: FakeRequest): boolean {
  return request.path === "/RetrieveTotalRecordCount(EntityNames=@p1)";
}

function namesCounted(request: FakeRequest): Array<string> {
  return JSON.parse(request.query.get("@p1") || "[]") as Array<string>;
}

function useFake(fake: FakeDataverse): void {
  jest.spyOn(DataSourceHttpFetch, "fetch").mockImplementation(fake.transport);
  jest.spyOn(DataverseApi, "sleep").mockResolvedValue(undefined);
}

async function collect(
  options: Partial<TableHealthCollectOptions> = {},
  connection: JSONObject = {},
): Promise<TableHealthSnapshot> {
  return await collectTableHealth(
    { engine: "dataverse", connectionString: fakeConnectionString(connection) },
    { maxTables: 100, maxColumns: 10_000, exclusions: [], ...options },
  );
}

function names(snapshot: TableHealthSnapshot): Array<string> {
  return snapshot.tables.map((table: CollectedTable): string => {
    return table.name;
  });
}

function tableOf(snapshot: TableHealthSnapshot, name: string): CollectedTable {
  const found: CollectedTable | undefined = snapshot.tables.find(
    (table: CollectedTable): boolean => {
      return table.name === name;
    },
  );

  if (!found) {
    throw new Error(`No table ${name}`);
  }

  return found;
}

function unwatchedNames(snapshot: TableHealthSnapshot): Array<string> {
  return (snapshot.unwatchedTables || []).map(
    (table: UnwatchedTable): string => {
      expect(table.schema).toBe("dbo");

      return table.name;
    },
  );
}

function definition(
  logicalName: string,
  overrides: JSONObject = {},
): JSONObject {
  return {
    LogicalName: logicalName,
    EntitySetName: `${logicalName}s`,
    TableType: "Standard",
    IsCustomEntity: false,
    IsIntersect: false,
    IsPrivate: false,
    IsLogicalEntity: false,
    IsActivityParty: false,
    IsBPFEntity: false,
    ...overrides,
  };
}

function client(fake: FakeDataverse): DataverseApi {
  return new DataverseApi({
    connection: fakeConnection(),
    transport: fake.transport,
    sleep: async (): Promise<void> => {},
  });
}

function requestError(reason: string): DataverseRequestError {
  return new DataverseRequestError({
    message: reason,
    reason,
    statusCode: 400,
    errorCode: "0x80040203",
    requestId: null,
    attempts: 1,
  });
}

describe("which custom tables are the environment's own", () => {
  test.each([
    ["cr8a3_project", "a random prefix Power Apps gives a publisher"],
    ["new_invoiceline", "the default publisher's prefix"],
    ["contoso_sensordata", "a publisher's own prefix"],
    ["ab_thing", "a prefix of two characters, the shortest"],
    ["abcd1234_thing", "a prefix of eight characters, the longest"],
  ])("%s, with %s", (logicalName: string) => {
    expect(
      isOwnCustomDataverseTable(
        definition(logicalName, { IsCustomEntity: true }),
      ),
    ).toBe(true);
  });

  test.each([
    ["aiinsightcard", "no prefix: one of Microsoft's own solutions'"],
    ["flowlog", "no prefix: one of Microsoft's own solutions'"],
    ["msdyn_workorder", "Dynamics 365's prefix"],
    ["msdynmkt_journey", "another of Microsoft's ms prefixes"],
    ["adx_webpage", "Power Pages' old prefix"],
    ["a_thing", "a prefix of one character, which no publisher has"],
    ["abcdefghi_thing", "a prefix of nine characters, which no publisher has"],
    ["_thing", "an underscore first"],
  ])("not %s, with %s", (logicalName: string) => {
    expect(
      isOwnCustomDataverseTable(
        definition(logicalName, { IsCustomEntity: true }),
      ),
    ).toBe(false);
  });

  test("a table that is not custom is never the environment's own, whatever its name", () => {
    expect(isOwnCustomDataverseTable(definition("cr8a3_project"))).toBe(false);
  });
});

describe("the tables watched by default", () => {
  const DEFINITIONS: Array<JSONObject> = [
    definition("account"),
    definition("incident"),
    definition("systemuser"),
    definition("cr8a3_project", { IsCustomEntity: true }),
    definition("aiinsightcard", { IsCustomEntity: true }),
    definition("flowlog", { IsCustomEntity: true }),
    definition("msdyn_workorder", { IsCustomEntity: true }),
    definition("cr8a3_projectmember", {
      IsCustomEntity: true,
      IsIntersect: true,
    }),
    definition("cr8a3_reading", { IsCustomEntity: true, TableType: "Virtual" }),
    // Never watched, nor offered: Dataverse's own internals.
    definition("privatething", { IsPrivate: true }),
    definition("logicalthing", { IsLogicalEntity: true }),
    definition("Not A Name"),
    definition("nosetname", { EntitySetName: "" }),
  ];

  test("are the core tables and the custom tables with a publisher's prefix that is not Microsoft's", () => {
    expect(
      selectDataverseTables(DEFINITIONS, []).tables.map(
        (table: { logicalName: string }): string => {
          return table.logicalName;
        },
      ),
    ).toEqual(["account", "cr8a3_project", "incident"]);
  });

  test("every other table that could be named is unwatched, in order", () => {
    expect(selectDataverseTables(DEFINITIONS, []).unwatchedNames).toEqual([
      "aiinsightcard",
      "cr8a3_projectmember",
      "cr8a3_reading",
      "flowlog",
      "msdyn_workorder",
      "systemuser",
    ]);
  });

  test("a table named to watch is watched, Microsoft's too, and is no longer unwatched", () => {
    const selection: ReturnType<typeof selectDataverseTables> =
      selectDataverseTables(DEFINITIONS, [
        "msdyn_workorder",
        "aiinsightcard",
        "cr8a3_gone",
      ]);

    expect(
      selection.tables.map((table: { logicalName: string }): string => {
        return table.logicalName;
      }),
    ).toEqual([
      "account",
      "aiinsightcard",
      "cr8a3_project",
      "incident",
      "msdyn_workorder",
    ]);
    expect(selection.unwatchedNames).toEqual([
      "cr8a3_projectmember",
      "cr8a3_reading",
      "flowlog",
      "systemuser",
    ]);
    expect(selection.unknownNames).toEqual(["cr8a3_gone"]);
  });
});

describe("the table a Dataverse answer names", () => {
  const GROUP: Array<string> = [
    "activityfileattachment",
    "aiinsightcard",
    "cr123_secret",
    "account",
  ];

  test("is the one table of the group it names as a word of its own", () => {
    expect(
      getTableNamedByDataverseError(
        requestError(
          "Dataverse answered 400 (0x80040203): Entity aiinsightcard is not valid for read.",
        ),
        GROUP,
      ),
    ).toBe("aiinsightcard");
    expect(
      getTableNamedByDataverseError(
        requestError(
          "Dataverse refused the app (403, 0x80040220): Principal user is missing prvReadcr123_secret privilege for entity 'cr123_secret'.",
        ),
        GROUP,
      ),
    ).toBe("cr123_secret");
  });

  test("is found whatever its case, as a schema name writes it", () => {
    expect(
      getTableNamedByDataverseError(
        requestError("Entity AIInsightCard is not valid for read."),
        GROUP,
      ),
    ).toBe("aiinsightcard");
  });

  test("is none when the answer names no table of the group, a name only inside a word, or two of them", () => {
    expect(
      getTableNamedByDataverseError(
        requestError("Dataverse answered 500: Snapshot unavailable."),
        GROUP,
      ),
    ).toBe(null);
    expect(
      getTableNamedByDataverseError(
        requestError(
          "Principal user is missing prvReadcr123_secret privilege.",
        ),
        GROUP,
      ),
    ).toBe(null);
    expect(
      getTableNamedByDataverseError(
        requestError("Entity flowlog is not valid for read."),
        GROUP,
      ),
    ).toBe(null);
    expect(
      getTableNamedByDataverseError(
        requestError("Entity aiinsightcard refers to account."),
        GROUP,
      ),
    ).toBe(null);
  });
});

describe("a collection of the issue's environment", () => {
  test("watches the core tables and the customer's own, never Microsoft's unprefixed tables", async () => {
    const fake: FakeDataverse = new FakeDataverse(ENVIRONMENT);

    useFake(fake);

    const snapshot: TableHealthSnapshot = await collect();

    expect(names(snapshot)).toEqual(WATCHED_BY_DEFAULT);
    expect(snapshot.isComplete).toBe(true);
    // Nothing refused: aiinsightcard is not counted, nor read at all.
    expect(snapshot.warnings).toEqual([]);
    expect(snapshot.skippedTables).toBe(null);
    expect(
      fake.texts.some((text: string): boolean => {
        return text.includes("aiinsightcard");
      }),
    ).toBe(false);
  });

  test("counts every watched table, the large core one among them, in one request", async () => {
    const fake: FakeDataverse = new FakeDataverse(ENVIRONMENT);

    useFake(fake);

    const snapshot: TableHealthSnapshot = await collect();
    const counts: Array<FakeRequest> = fake.requests.filter(isCount);

    expect(counts).toHaveLength(1);
    expect(namesCounted(counts[0]!)).toEqual(WATCHED_BY_DEFAULT);
    expect(tableOf(snapshot, "incident").estimatedRows).toBe(2_500_000);
    // Its newest row, about 30 seconds old: read, not left out with a group.
    expect(tableOf(snapshot, "incident").secondsSinceChange).toBeGreaterThan(
      25,
    );
    expect(
      tableOf(snapshot, "incident").secondsSinceChange,
    ).toBeLessThanOrEqual(35);
  });

  test("says the environment's other tables, Microsoft's among them, so those watched before are forgotten", async () => {
    useFake(new FakeDataverse(ENVIRONMENT));

    const snapshot: TableHealthSnapshot = await collect();

    expect(unwatchedNames(snapshot)).toEqual(
      [
        "cr8a3_projectmember",
        "msdyn_workorder",
        "systemuser",
        ...MICROSOFT_SOLUTION_TABLES.map((table: FakeTable): string => {
          return table.logicalName;
        }),
      ].sort(),
    );
  });

  test("watches Work Orders once the Settings page names them, with what the connection names", async () => {
    const fake: FakeDataverse = new FakeDataverse(ENVIRONMENT);

    useFake(fake);

    const snapshot: TableHealthSnapshot = await collect(
      { watchedTables: ["msdyn_workorder"] },
      { tables: ["systemuser"] },
    );

    expect(names(snapshot)).toEqual(
      [...WATCHED_BY_DEFAULT, "msdyn_workorder", "systemuser"].sort(),
    );
    expect(tableOf(snapshot, "msdyn_workorder").estimatedRows).toBe(70_000);
    expect(tableOf(snapshot, "msdyn_workorder").entitySetName).toBe(
      "msdyn_workorders",
    );
    expect(unwatchedNames(snapshot)).not.toContain("msdyn_workorder");
    expect(unwatchedNames(snapshot)).not.toContain("systemuser");
    expect(snapshot.warnings).toEqual([]);
  });

  test("leaves out what the Settings page holds that is no logical name, and says which named tables the environment lacks", async () => {
    useFake(new FakeDataverse(ENVIRONMENT));

    const snapshot: TableHealthSnapshot = await collect({
      watchedTables: [
        "msdyn_workorder",
        "Work Order",
        "cr8a3_gone",
        42 as unknown as string,
      ],
    });

    expect(names(snapshot)).toContain("msdyn_workorder");
    expect(snapshot.warnings).toEqual([
      "Tables named to watch that this environment does not have, or that cannot be watched: cr8a3_gone.",
    ]);
  });

  test("a table named that Dataverse will not count is left out of the counts alone, in one more request", async () => {
    const fake: FakeDataverse = new FakeDataverse(ENVIRONMENT);

    useFake(fake);

    const snapshot: TableHealthSnapshot = await collect({
      watchedTables: ["aiinsightcard", "msdyn_workorder"],
    });
    const counts: Array<FakeRequest> = fake.requests.filter(isCount);

    expect(counts).toHaveLength(2);
    expect(namesCounted(counts[0]!)).toContain("aiinsightcard");
    expect(namesCounted(counts[1]!)).not.toContain("aiinsightcard");
    expect(namesCounted(counts[1]!)).toHaveLength(6);
    expect(tableOf(snapshot, "aiinsightcard").estimatedRows).toBe(null);
    expect(tableOf(snapshot, "incident").estimatedRows).toBe(2_500_000);
    expect(tableOf(snapshot, "msdyn_workorder").estimatedRows).toBe(70_000);
    expect(snapshot.warnings).toEqual([
      "The row counts of 1 table could not be read (aiinsightcard): Dataverse answered 400 (0x80040203): Entity aiinsightcard is not valid for read.",
    ]);
    // Remembered, so the next collections leave it out of the counts without asking (#9541).
    expect(snapshot.skippedTables!.tables).toEqual([
      expect.objectContaining({
        table: "aiinsightcard",
        read: SkippedTableRead.RowCount,
        reason:
          "Dataverse answered 400 (0x80040203): Entity aiinsightcard is not valid for read.",
        refusals: 1,
      }),
    ]);

    const next: TableHealthSnapshot = await collect({
      watchedTables: ["aiinsightcard", "msdyn_workorder"],
      skippedTables: snapshot.skippedTables,
    });
    const nextCounts: Array<FakeRequest> = fake.requests
      .filter(isCount)
      .slice(2);

    expect(nextCounts).toHaveLength(1);
    expect(namesCounted(nextCounts[0]!)).not.toContain("aiinsightcard");
    expect(next.warnings).toEqual([
      "1 table Dataverse refused before is skipped until its next try (aiinsightcard). Collect Now asks it again at once.",
    ]);
  });

  test("a table named on the Settings page starts the refused tables over, as one named in the connection does", async () => {
    useFake(
      new FakeDataverse(ENVIRONMENT).answer((request: FakeRequest) => {
        return isCount(request) && namesCounted(request).includes("contact")
          ? fakeError(
              403,
              "0x80040220",
              "Principal user is missing prvReadContact privilege for entity 'contact'.",
            )
          : null;
      }),
    );

    const first: TableHealthSnapshot = await collect();
    const unchanged: TableHealthSnapshot = await collect({
      skippedTables: first.skippedTables,
      watchedTables: [],
    });
    const named: TableHealthSnapshot = await collect({
      skippedTables: first.skippedTables,
      watchedTables: ["msdyn_workorder"],
    });

    expect(first.skippedTables!.tables).toHaveLength(1);
    // Nothing named: the same environment, and the refusal is still remembered.
    expect(unchanged.skippedTables!.fingerprint).toBe(
      first.skippedTables!.fingerprint,
    );
    expect(unchanged.skippedTables!.tables[0]!.refusals).toBe(1);
    // Another table named: another environment to read, every refused table asked again.
    expect(named.skippedTables!.fingerprint).not.toBe(
      first.skippedTables!.fingerprint,
    );
  });

  test("a table list read in parts says no unwatched table, so none is forgotten", async () => {
    useFake(
      new FakeDataverse(ENVIRONMENT).answer((request: FakeRequest) => {
        return request.path === "/EntityDefinitions" &&
          !request.query.has("$filter") &&
          !request.query.has("$expand")
          ? fakeEmpty(503)
          : null;
      }),
    );

    const snapshot: TableHealthSnapshot = await collect();

    expect(snapshot.isComplete).toBe(false);
    expect(snapshot.unwatchedTables).toBeUndefined();
    expect(names(snapshot)).toEqual(WATCHED_BY_DEFAULT);
  });

  test("a table list Dataverse pages is read whole, the unwatched tables of every page with it", async () => {
    const fake: FakeDataverse = new FakeDataverse(ENVIRONMENT);
    const all: Array<JSONObject> = ENVIRONMENT.map(
      (table: FakeTable): JSONObject => {
        return definition(table.logicalName, {
          TableType: table.tableType || "Standard",
          IsCustomEntity: table.isCustomEntity === true,
          IsIntersect: table.isIntersect === true,
        });
      },
    );

    fake.answer((request: FakeRequest) => {
      if (
        request.path !== "/EntityDefinitions" ||
        request.query.has("$filter") ||
        request.query.has("$expand")
      ) {
        return null;
      }

      return request.query.has("$skiptoken")
        ? fakeJson({ value: all.slice(8) })
        : fakeJson({
            value: all.slice(0, 8),
            "@odata.nextLink": `https://${FAKE_HOST}/api/data/v9.2/EntityDefinitions?$skiptoken=2`,
          });
    });
    useFake(fake);

    const snapshot: TableHealthSnapshot = await collect();

    expect(names(snapshot)).toEqual(WATCHED_BY_DEFAULT);
    expect(snapshot.isComplete).toBe(true);
    // aiinsightcard and flowlog are on the second page.
    expect(unwatchedNames(snapshot)).toContain("aiinsightcard");
    expect(unwatchedNames(snapshot)).toContain("flowlog");
    expect(unwatchedNames(snapshot)).toContain("systemuser");
  });

  test("the environment of the default fake: its Microsoft app table and its intersect table are unwatched", async () => {
    useFake(new FakeDataverse(FAKE_TABLES));

    const snapshot: TableHealthSnapshot = await collect();

    expect(unwatchedNames(snapshot)).toEqual([
      "cr123_projectmember",
      "msdyn_workorder",
      "systemuser",
    ]);
  });
});

describe("the counts of a group with tables Dataverse will not count", () => {
  // Fifty tables of the environment's own, two Dataverse will not count, one in each half.
  function fiftyWithTwoRefused(): Array<FakeTable> {
    return Array.from(
      { length: 50 },
      (_: unknown, index: number): FakeTable => {
        const logicalName: string = `cr8a3_t${String(index).padStart(2, "0")}`;

        return {
          logicalName,
          isCustomEntity: true,
          rows: index,
          changedSecondsAgo: 60,
          ...(index === 3 || index === 40 ? { isNotValidForRead: true } : {}),
        };
      },
    );
  }

  function namesOf(tables: Array<FakeTable>): Array<string> {
    return tables.map((table: FakeTable): string => {
      return table.logicalName;
    });
  }

  test("count every other table: each named table is left out alone, a request each", async () => {
    const tables: Array<FakeTable> = fiftyWithTwoRefused();
    const fake: FakeDataverse = new FakeDataverse(tables);
    const read: DataverseTablesRead<Map<string, number>> = await client(
      fake,
    ).countRows(namesOf(tables));

    // Before #12552 both halves failed, and all fifty were left out.
    expect(read.result.size).toBe(48);
    expect(read.result.get("cr8a3_t49")).toBe(49);
    expect(read.skipped).toEqual([
      {
        logicalNames: ["cr8a3_t03"],
        reason:
          "Dataverse answered 400 (0x80040203): Entity cr8a3_t03 is not valid for read.",
      },
      {
        logicalNames: ["cr8a3_t40"],
        reason:
          "Dataverse answered 400 (0x80040203): Entity cr8a3_t40 is not valid for read.",
      },
    ]);
    expect(read.throttle).toBe(null);
    // The group, then the group without each table named.
    expect(fake.requests.filter(isCount)).toHaveLength(3);
  });

  test("when the group's answer names none, its halves are asked, and a half whose answer names a table is asked without it", async () => {
    const tables: Array<FakeTable> = fiftyWithTwoRefused();
    const fake: FakeDataverse = new FakeDataverse(tables).answer(
      (request: FakeRequest) => {
        // A request too large for the service, as a URL past its limit is.
        return isCount(request) && namesCounted(request).length === 50
          ? fakeError(400, "0x80048d19", "The request is too large.")
          : null;
      },
    );
    const read: DataverseTablesRead<Map<string, number>> = await client(
      fake,
    ).countRows(namesOf(tables));

    expect(read.result.size).toBe(48);
    expect(
      read.skipped.map((entry: { logicalNames: Array<string> }) => {
        return entry.logicalNames;
      }),
    ).toEqual([["cr8a3_t03"], ["cr8a3_t40"]]);
    // The group, its two halves, then each half without its table.
    expect(fake.requests.filter(isCount)).toHaveLength(5);
  });

  test("a throttle while a group is asked again stops the counts, with what was learned", async () => {
    const tables: Array<FakeTable> = fiftyWithTwoRefused();
    const fake: FakeDataverse = new FakeDataverse(tables).answer(
      (request: FakeRequest): DataSourceHttpResponse | null => {
        return isCount(request) && namesCounted(request).length === 49
          ? fakeError(
              429,
              "0x80072322",
              "Number of requests exceeded the limit of 6000 over time window of 300 seconds.",
              { "retry-after": "120" },
            )
          : null;
      },
    );
    const read: DataverseTablesRead<Map<string, number>> = await client(
      fake,
    ).countRows(namesOf(tables));

    expect(read.result.size).toBe(0);
    expect(read.skipped).toEqual([
      {
        logicalNames: ["cr8a3_t03"],
        reason:
          "Dataverse answered 400 (0x80040203): Entity cr8a3_t03 is not valid for read.",
      },
    ]);
    expect(read.throttle?.retryAfterInSeconds).toBe(120);
  });

  test("a 401 while a group is asked again stops every read", async () => {
    const tables: Array<FakeTable> = fiftyWithTwoRefused();
    const fake: FakeDataverse = new FakeDataverse(tables).answer(
      (request: FakeRequest) => {
        return isCount(request) && namesCounted(request).length === 49
          ? fakeError(401, "0x8006088a", "The token has expired.")
          : null;
      },
    );

    await expect(
      client(fake).countRows(namesOf(tables)),
    ).rejects.toBeInstanceOf(DataverseRequestError);
  });

  test("the definitions and the columns are asked again without the table named too", async () => {
    const fake: FakeDataverse = new FakeDataverse(ENVIRONMENT).answer(
      (request: FakeRequest) => {
        const filter: string = request.query.get("$filter") || "";

        return request.path === "/EntityDefinitions" &&
          request.query.has("$expand") &&
          filter.includes("'flowlog'")
          ? notValidForRead("flowlog")
          : null;
      },
    );
    const read: DataverseTablesRead<Map<string, Array<JSONObject>>> =
      await client(fake).listColumns([
        "account",
        "flowlog",
        "incident",
        "contact",
      ]);

    expect(Array.from(read.result.keys()).sort()).toEqual([
      "account",
      "contact",
      "incident",
    ]);
    expect(read.skipped).toEqual([
      {
        logicalNames: ["flowlog"],
        reason:
          "Dataverse answered 400 (0x80040203): Entity flowlog is not valid for read.",
      },
    ]);
    // The group, then the group without it: never one table at a time.
    expect(
      fake.requests.filter((request: FakeRequest): boolean => {
        return request.query.has("$expand");
      }),
    ).toHaveLength(2);
  });
});
