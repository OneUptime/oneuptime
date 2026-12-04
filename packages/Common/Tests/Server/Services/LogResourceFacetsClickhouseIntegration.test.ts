import {
  setTimeout as nodeSetTimeout,
  clearTimeout as nodeClearTimeout,
} from "timers";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import AnalyticsBaseModel from "../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Log from "../../../Models/AnalyticsModels/Log";
import { ClickHouseClientConfigOptions } from "../../../Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "../../../Server/Infrastructure/ClickhouseDatabase";
import { ClickHouseSettings } from "../../../Server/Services/AnalyticsDatabaseService";
import LogAggregationService, {
  FacetValue,
  ResourceFacetsRequest,
} from "../../../Server/Services/LogAggregationService";
import LogService from "../../../Server/Services/LogService";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "../../../Server/Utils/AnalyticsDatabase/StatementGenerator";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";

/*
 * THE LOGS EXPLORER'S RESOURCE FACETS, COUNTED BY ONE READ, IN A REAL
 * CLICKHOUSE (issue #12698).
 *
 * Services and every resource type that listed rows used to be counted by
 * a read each (getFacetValues). Two or more are now counted by one
 * (getResourceFacetValues), grouped by a number for the owner type and the
 * id, with LIMIT BY. This holds that each facet's answer is the one its own
 * read gives, on the default analyzer and the older one, with and without
 * filters and limits. The fixture has the rows each read must leave out:
 * untyped (NULL) rows, rows past their retention, rows outside the window
 * and another project's. It also holds that idx_service_type still skips
 * the granules that hold none of the types asked for.
 *
 * Opt in against a local ClickHouse server, for example
 *   docker run --rm -p 127.0.0.1:8193:8123 -e CLICKHOUSE_PASSWORD=test clickhouse/clickhouse-server:26.7
 * then TEST_CLICKHOUSE_URL=http://default:test@localhost:8193 npx jest <this file>.
 * The App Test workflow runs it (npm run test-clickhouse). The suite
 * creates and removes only its own uniquely named database.
 */
const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(240000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `log_resource_facets_${process.pid}_${Date.now()}`;

const PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012698",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012697",
);

function id(suffix: string): string {
  return `0192f1a0-0000-7000-8000-0000001269${suffix}`;
}

const CHECKOUT: string = id("a1");
const BILLING: string = id("a2");
const UNTYPED_SERVICE: string = id("a3");
const SEARCH: string = id("a4");
const WEB_01: string = id("b1");
const WEB_02: string = id("b2");
const WEB_03: string = id("b3");
const STOREFRONT: string = id("c1");
const PROD_CLUSTER: string = id("d1");

const MINUTE_IN_MS: number = 60 * 1000;
const DAY_IN_MS: number = 24 * 60 * MINUTE_IN_MS;
// 18:00 UTC of the day before: the window lies in one day's partition.
const NOW: Date = new Date(
  Math.floor(Date.now() / DAY_IN_MS) * DAY_IN_MS - 6 * 60 * MINUTE_IN_MS,
);
const WINDOW_START: Date = new Date(NOW.getTime() - 60 * MINUTE_IN_MS);

const RESOURCE_FACET_KEYS: Array<string> = [
  "primaryEntityId",
  "hostId",
  "rumApplicationId",
  "kubernetesClusterId",
  // A type the project has none of.
  "dockerHostId",
];

interface RowGroup {
  count: number;
  primaryEntityId: string;
  primaryEntityType: string | null;
  severityText: string;
  body: string;
  method: string;
  // Minutes after the window's start the group's first row is at.
  minute: number;
  traceId?: string | undefined;
  expired?: boolean | undefined;
  projectId?: ObjectID | undefined;
  // Minutes before the window's start, for rows outside it.
  minutesBefore?: number | undefined;
}

const TRACE_ID: string = "4bf92f3577b34da6a3ce929d0e0e4736";

// Counts that differ, so each facet's order is the busiest first, never a tie.
const GROUPS: Array<RowGroup> = [
  // A Service's lines typed OpenTelemetry, and some written without a type.
  {
    count: 33,
    primaryEntityId: CHECKOUT,
    primaryEntityType: "OpenTelemetry",
    severityText: "Error",
    body: "payment timed out",
    method: "POST",
    minute: 5,
    traceId: TRACE_ID,
  },
  {
    count: 4,
    primaryEntityId: CHECKOUT,
    primaryEntityType: "",
    severityText: "Information",
    body: "cart loaded",
    method: "GET",
    minute: 20,
  },
  {
    count: 21,
    primaryEntityId: BILLING,
    primaryEntityType: "",
    severityText: "Warning",
    body: "invoice retried",
    method: "POST",
    minute: 10,
  },
  {
    count: 2,
    primaryEntityId: SEARCH,
    primaryEntityType: "OpenTelemetry",
    severityText: "Information",
    body: "query served",
    method: "GET",
    minute: 30,
  },
  // No type at all: no facet counts it, as no facet's own read did.
  {
    count: 6,
    primaryEntityId: UNTYPED_SERVICE,
    primaryEntityType: null,
    severityText: "Error",
    body: "payment timed out",
    method: "POST",
    minute: 12,
  },
  {
    count: 19,
    primaryEntityId: WEB_01,
    primaryEntityType: "Host",
    severityText: "Error",
    body: "disk timed out",
    method: "GET",
    minute: 15,
  },
  {
    count: 8,
    primaryEntityId: WEB_02,
    primaryEntityType: "Host",
    severityText: "Information",
    body: "disk at 40%",
    method: "GET",
    minute: 25,
  },
  {
    count: 1,
    primaryEntityId: WEB_03,
    primaryEntityType: "Host",
    severityText: "Warning",
    body: "disk at 91%",
    method: "GET",
    minute: 35,
  },
  {
    count: 15,
    primaryEntityId: STOREFRONT,
    primaryEntityType: "RealUserMonitor",
    severityText: "Information",
    body: "page viewed",
    method: "GET",
    minute: 40,
  },
  // A cluster's lines, all in the window's first minute.
  {
    count: 5,
    primaryEntityId: PROD_CLUSTER,
    primaryEntityType: "KubernetesCluster",
    severityText: "Warning",
    body: "pod restarted",
    method: "GET",
    minute: 0,
  },
  // Past their retention.
  {
    count: 4,
    primaryEntityId: WEB_01,
    primaryEntityType: "Host",
    severityText: "Error",
    body: "disk timed out",
    method: "GET",
    minute: 16,
    expired: true,
  },
  // Before the window.
  {
    count: 7,
    primaryEntityId: STOREFRONT,
    primaryEntityType: "RealUserMonitor",
    severityText: "Information",
    body: "page viewed",
    method: "GET",
    minute: 0,
    minutesBefore: 30,
  },
  // Another project's Host, with the same id.
  {
    count: 9,
    primaryEntityId: WEB_01,
    primaryEntityType: "Host",
    severityText: "Error",
    body: "disk timed out",
    method: "GET",
    minute: 15,
    projectId: OTHER_PROJECT_ID,
  },
];

function fixtureRows(): Array<JSONObject> {
  const rows: Array<JSONObject> = [];

  for (const group of GROUPS) {
    for (let index: number = 0; index < group.count; index++) {
      const time: Date = new Date(
        WINDOW_START.getTime() +
          (group.minute - (group.minutesBefore || 0)) * MINUTE_IN_MS +
          (index + 1) * 1000,
      );
      const retention: Date = group.expired
        ? OneUptimeDate.addRemoveDays(new Date(), -2)
        : OneUptimeDate.addRemoveDays(new Date(), 30);

      rows.push({
        _id: ObjectID.generate().toString(),
        projectId: (group.projectId || PROJECT_ID).toString(),
        primaryEntityId: group.primaryEntityId,
        primaryEntityType: group.primaryEntityType,
        time: OneUptimeDate.toClickhouseDateTime64(time),
        timeUnixNano: String(time.getTime() * 1000000),
        severityText: group.severityText,
        severityNumber: 9,
        body: group.body,
        attributes: { "http.method": group.method },
        attributeKeys: ["http.method"],
        traceId: group.traceId || "",
        spanId: "",
        entityKeys: [],
        retentionDate: OneUptimeDate.toClickhouseDateTime(retention),
      });
    }
  }

  return rows;
}

type WiredService = {
  database: ClickhouseDatabase;
  databaseClient: ClickhouseClient | null;
};

interface Connection {
  database: ClickhouseDatabase;
  client: ClickhouseClient;
}

integration("log resource facets, one read, in a real ClickHouse", () => {
  let current: Connection;
  let older: Connection | null = null;
  const service: WiredService = LogService as unknown as WiredService;
  let was: WiredService | null = null;

  const table: string = new Log().tableName;

  function useConnection(connection: Connection): void {
    service.database = connection.database;
    service.databaseClient = connection.client;
  }

  // Each check, on the default analyzer and on the older one.
  async function onBothAnalyzers(check: () => Promise<void>): Promise<void> {
    useConnection(current);
    await check();

    if (older) {
      useConnection(older);
      await check();
      useConnection(current);
    }
  }

  const window: { projectId: ObjectID; startTime: Date; endTime: Date } = {
    projectId: PROJECT_ID,
    startTime: WINDOW_START,
    endTime: NOW,
  };

  // Every facet's answer from its own read, as the endpoint read them before.
  async function eachOwnRead(
    request: Omit<ResourceFacetsRequest, "facetKeys">,
    facetKeys: Array<string>,
  ): Promise<Record<string, Array<FacetValue>>> {
    const answers: Record<string, Array<FacetValue>> = {};

    for (const facetKey of facetKeys) {
      answers[facetKey] = await LogAggregationService.getFacetValues({
        ...request,
        facetKey,
      });
    }

    return answers;
  }

  async function sharedRead(
    request: Omit<ResourceFacetsRequest, "facetKeys">,
    facetKeys: Array<string>,
  ): Promise<{
    facets: Record<string, Array<FacetValue>>;
    statements: Array<Statement>;
  }> {
    const statements: Array<Statement> = [];
    const execute: (statement: Statement) => Promise<unknown> = (
      LogService as unknown as {
        executeQuery: (statement: Statement) => Promise<unknown>;
      }
    ).executeQuery.bind(LogService);
    const spy: { mockRestore: () => void } = jest
      .spyOn(LogService, "executeQuery")
      .mockImplementation(((statement: Statement): Promise<unknown> => {
        statements.push(statement);
        return execute(statement);
      }) as never) as unknown as { mockRestore: () => void };

    try {
      const facets: Record<
        string,
        Array<FacetValue>
      > = await LogAggregationService.getResourceFacetValues({
        ...request,
        facetKeys,
      });

      return { facets, statements };
    } finally {
      spy.mockRestore();
    }
  }

  /*
   * The granules idx_service_type leaves a read of, of those it is handed:
   * EXPLAIN indexes = 1's "Granules: kept/handed" under the index's name.
   */
  async function granulesOf(
    statement: Statement,
  ): Promise<{ kept: number; handed: number }> {
    const result: { text: () => Promise<string> } = await current.client.query({
      query: `EXPLAIN indexes = 1 ${statement.query.substring(0, statement.query.indexOf(" SETTINGS "))}`,
      query_params: statement.query_params,
      format: "TabSeparatedRaw",
    });
    const plan: string = await result.text();
    const afterIndex: string = plan.substring(
      plan.indexOf("Name: idx_service_type"),
    );
    const granules: RegExpMatchArray | null = afterIndex.match(
      /Granules: (\d+)\/(\d+)/,
    );

    expect(plan).toContain("Name: idx_service_type");
    expect(granules).not.toBeNull();

    return { kept: Number(granules![1]), handed: Number(granules![2]) };
  }

  beforeAll(async (): Promise<void> => {
    // The real ClickHouse HTTP client needs Node timers with unref().
    jest.spyOn(globalThis, "setTimeout").mockImplementation(nodeSetTimeout);
    jest.spyOn(globalThis, "clearTimeout").mockImplementation(nodeClearTimeout);

    const url: URL = new URL(endpoint!);

    if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
      throw new Error(
        "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
      );
    }

    const options: ClickHouseClientConfigOptions = {
      url: `${url.protocol}//${url.host}`,
      username:
        decodeURIComponent(url.username) ||
        process.env["CLICKHOUSE_USER"] ||
        "default",
      password: url.username
        ? decodeURIComponent(url.password)
        : process.env["CLICKHOUSE_PASSWORD"] || "",
      request_timeout: 120000,
    };
    const admin: ClickhouseDatabase = new ClickhouseDatabase(options);
    const adminClient: ClickhouseClient = await admin.connect(options);

    await adminClient.command({ query: `CREATE DATABASE ${database}` });
    await adminClient.close();

    const testOptions: ClickHouseClientConfigOptions = { ...options, database };
    const clickhouse: ClickhouseDatabase = new ClickhouseDatabase(testOptions);

    current = {
      database: clickhouse,
      client: await clickhouse.connect(testOptions),
    };

    const model: AnalyticsBaseModel = new Log();
    const columns: Statement = new StatementGenerator<AnalyticsBaseModel>({
      modelType: Log as unknown as { new (): AnalyticsBaseModel },
      database: clickhouse,
    }).toColumnsCreateStatement(model.tableColumns);

    // Granules of 8 rows, so the fixture's types lie in granules of their own.
    await current.client.command({
      query: `CREATE TABLE ${database}.${table} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")}) SETTINGS index_granularity = 8`,
      query_params: columns.query_params,
    });
    await current.client.insert({
      table: `${database}.${table}`,
      values: fixtureRows(),
      format: "JSONEachRow",
    });
    // One part, so granules hold what the fixture says they hold.
    await current.client.command({
      query: `OPTIMIZE TABLE ${database}.${table} FINAL`,
    });

    // The older analyzer, under whichever of its names this server knows.
    const found: { json: () => Promise<unknown> } = await current.client.query({
      query:
        "SELECT name FROM system.settings WHERE name IN ('enable_analyzer', 'allow_experimental_analyzer') ORDER BY name = 'enable_analyzer' DESC LIMIT 1",
      format: "JSONEachRow",
    });
    const [setting] = (await found.json()) as Array<{ name: string }>;

    if (setting) {
      const olderOptions: ClickHouseClientConfigOptions = {
        ...testOptions,
        clickhouse_settings: { [setting.name]: 0 } as ClickHouseSettings,
      };
      const olderDatabase: ClickhouseDatabase = new ClickhouseDatabase(
        olderOptions,
      );

      older = {
        database: olderDatabase,
        client: await olderDatabase.connect(olderOptions),
      };
    }

    was = {
      database: service.database,
      databaseClient: service.databaseClient,
    };
    useConnection(current);
  });

  afterEach(() => {
    useConnection(current);
  });

  afterAll(async (): Promise<void> => {
    if (was) {
      service.database = was.database;
      service.databaseClient = was.databaseClient;
    }

    if (current) {
      try {
        await current.client.command({
          query: `DROP DATABASE IF EXISTS ${database}`,
        });
      } finally {
        await current.client.close();
      }
    }

    if (older) {
      await older.client.close();
    }

    jest.restoreAllMocks();
  });

  test("each facet answers what its own read answers, and the values are the fixture's", async () => {
    await onBothAnalyzers(async (): Promise<void> => {
      const { facets, statements } = await sharedRead(
        window,
        RESOURCE_FACET_KEYS,
      );

      expect(statements).toHaveLength(1);
      expect(facets).toEqual(await eachOwnRead(window, RESOURCE_FACET_KEYS));
      expect(facets).toEqual({
        // A Service's typed and untyped lines together; no NULL.
        primaryEntityId: [
          { value: CHECKOUT, count: 37 },
          { value: BILLING, count: 21 },
          { value: SEARCH, count: 2 },
        ],
        // No expired line, and not the other project's.
        hostId: [
          { value: WEB_01, count: 19 },
          { value: WEB_02, count: 8 },
          { value: WEB_03, count: 1 },
        ],
        // Not the lines before the window.
        rumApplicationId: [{ value: STOREFRONT, count: 15 }],
        kubernetesClusterId: [{ value: PROD_CLUSTER, count: 5 }],
        dockerHostId: [],
      });
    });
  });

  test("a limit keeps the busiest ids of each type, as each type's own read did", async () => {
    await onBothAnalyzers(async (): Promise<void> => {
      const request: Omit<ResourceFacetsRequest, "facetKeys"> = {
        ...window,
        limit: 2,
      };
      const { facets } = await sharedRead(request, RESOURCE_FACET_KEYS);

      expect(facets).toEqual(await eachOwnRead(request, RESOURCE_FACET_KEYS));
      expect(facets["primaryEntityId"]).toEqual([
        { value: CHECKOUT, count: 37 },
        { value: BILLING, count: 21 },
      ]);
      expect(facets["hostId"]).toEqual([
        { value: WEB_01, count: 19 },
        { value: WEB_02, count: 8 },
      ]);
    });
  });

  test.each([
    ["a severity", { severityTexts: ["Error"] }],
    ["a severity left out", { excludedSeverityTexts: ["Information"] }],
    ["a body search", { bodySearchText: "timed out" }],
    ["an attribute", { attributes: { "http.method": "POST" } }],
    ["a trace", { traceIds: [TRACE_ID] }],
    [
      "resources asked for",
      { serviceIds: [new ObjectID(CHECKOUT), new ObjectID(WEB_02)] },
    ],
    ["a resource left out", { excludedServiceIds: [new ObjectID(WEB_01)] }],
  ] as Array<[string, Partial<ResourceFacetsRequest>]>)(
    "with %s, each facet answers what its own read answers",
    async (_name: string, filters: Partial<ResourceFacetsRequest>) => {
      await onBothAnalyzers(async (): Promise<void> => {
        const request: Omit<ResourceFacetsRequest, "facetKeys"> = {
          ...window,
          ...filters,
        };
        const { facets } = await sharedRead(request, RESOURCE_FACET_KEYS);

        expect(facets).toEqual(await eachOwnRead(request, RESOURCE_FACET_KEYS));
      });
    },
  );

  test("filters narrow each facet: errors only", async () => {
    const { facets } = await sharedRead(
      { ...window, severityTexts: ["Error"] },
      RESOURCE_FACET_KEYS,
    );

    expect(facets).toEqual({
      primaryEntityId: [{ value: CHECKOUT, count: 33 }],
      hostId: [{ value: WEB_01, count: 19 }],
      rumApplicationId: [],
      kubernetesClusterId: [],
      dockerHostId: [],
    });
  });

  test("serviceId, the Services facet's old name, answers as primaryEntityId does", async () => {
    const { facets } = await sharedRead(window, [
      "serviceId",
      "primaryEntityId",
    ]);

    expect(facets["serviceId"]).toEqual(facets["primaryEntityId"]);
    expect(facets["serviceId"]).toEqual(
      (await eachOwnRead(window, ["serviceId"]))["serviceId"],
    );
  });

  test("resource types without Services: a Service's lines are counted by none", async () => {
    await onBothAnalyzers(async (): Promise<void> => {
      const facetKeys: Array<string> = ["kubernetesClusterId", "hostId"];
      const { facets } = await sharedRead(window, facetKeys);

      expect(facets).toEqual(await eachOwnRead(window, facetKeys));
      expect(facets["kubernetesClusterId"]).toEqual([
        { value: PROD_CLUSTER, count: 5 },
      ]);
    });
  });

  describe("the index", () => {
    test("types no row has: no granule is read", async () => {
      const { facets, statements } = await sharedRead(window, [
        "dockerHostId",
        "proxmoxClusterId",
      ]);

      expect(facets).toEqual({ dockerHostId: [], proxmoxClusterId: [] });
      expect(await granulesOf(statements[0]!)).toEqual({
        kept: 0,
        handed: expect.any(Number),
      });
    });

    test("a type in one minute: its granules are read, not the rest", async () => {
      const { statements } = await sharedRead(window, ["kubernetesClusterId"]);
      const granules: { kept: number; handed: number } = await granulesOf(
        statements[0]!,
      );

      expect(granules.kept).toBeGreaterThan(0);
      expect(granules.kept).toBeLessThan(granules.handed);
    });
  });
});
