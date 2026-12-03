import {
  setTimeout as nodeSetTimeout,
  clearTimeout as nodeClearTimeout,
} from "timers";
import { createClient, ClickHouseClient } from "@clickhouse/client";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import AnalyticsBaseModel from "../../../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import ExceptionInstance from "../../../../../Models/AnalyticsModels/ExceptionInstance";
import Log from "../../../../../Models/AnalyticsModels/Log";
import Metric from "../../../../../Models/AnalyticsModels/Metric";
import RumSession from "../../../../../Models/AnalyticsModels/RumSession";
import Span from "../../../../../Models/AnalyticsModels/Span";
import RumApplication from "../../../../../Models/DatabaseModels/RumApplication";
import Service from "../../../../../Models/DatabaseModels/Service";
import ClickhouseDatabase from "../../../../../Server/Infrastructure/ClickhouseDatabase";
import AnalyticsDatabaseService, {
  Results,
} from "../../../../../Server/Services/AnalyticsDatabaseService";
import RumApplicationService from "../../../../../Server/Services/RumApplicationService";
import ServiceService from "../../../../../Server/Services/ServiceService";
import { getClickhouseDatabaseName } from "../../../../../Server/Utils/AnalyticsDatabase/ClusterConfig";
import { Statement } from "../../../../../Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "../../../../../Server/Utils/AnalyticsDatabase/StatementGenerator";
import { ContentScanOptions } from "../../../../../Server/Utils/DataSecurity/DataSecurityScanTypes";
import {
  buildTelemetryOwnersOfTableStatement,
  buildTelemetryOwnersStatement,
  scanProjectTelemetry,
  SOURCES_LISTED_TOGETHER,
  splitOwnersBySource,
  TelemetrySampleSource,
  TelemetryStoreScan,
} from "../../../../../Server/Utils/DataSecurity/Telemetry/TelemetryDataScanner";
import LlmConversationPrivacy from "../../../../../Server/Utils/LlmObservability/LlmConversationPrivacy";
import logger from "../../../../../Server/Utils/Logger";
import { DataStoreKind } from "../../../../../Types/DataSecurity/DataStoreKind";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";

/*
 * EACH TABLE'S OWNERS, LISTED IN ONE READ, IN A REAL CLICKHOUSE (#12254).
 *
 * The hourly telemetry scan listed each source's owners in a read of its
 * own: the log table's window twice an hour (a service's logs, a RUM
 * application's), the span table's three times (a service's spans, its AI
 * calls, a RUM application's spans). It now lists each table's sources in
 * one read, each row naming the source it is an owner of. The unit tests
 * hold the statements to their shape; this sends them to a server, on
 * tables with the product's own columns and skip indexes, holding rows of
 * every kind a listing must tell apart:
 *
 *   - a service's rows, typed OpenTelemetry, or '' from before the type
 *     column existed, and one typed NULL;
 *   - a service whose spans are all AI calls, and a restricted AI tool;
 *   - two RUM applications, with as many rows as each other;
 *   - a Host's rows, which are neither a service's nor an application's;
 *   - rows outside the window, rows past their retention, and another
 *     project's rows.
 *
 * Each source's owners in the one read are exactly what its own listing
 * answers, at every limit and with every owner left out. The scan of the
 * project lists each table once and reads the stores it read before, the
 * same owners, the same counts and the same records; a project with no
 * RUM application lists none of its RUM telemetry.
 *
 * Opt in against a local ClickHouse server, for example
 *   docker run --rm -p 127.0.0.1:8193:8123 -e CLICKHOUSE_PASSWORD=test clickhouse/clickhouse-server:26.7
 * then TEST_CLICKHOUSE_URL=http://default:test@localhost:8193 npx jest <this file>.
 * The suite creates and removes only its own uniquely named database.
 */
const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];
jest.setTimeout(600000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;
const database: string = `telemetry_owner_listings_${process.pid}_${Date.now()}`;
// The database the product's statements name, swapped for this suite's own.
const defaultDatabase: string = getClickhouseDatabaseName();

const MINUTE: number = 60 * 1000;
const NOW: Date = new Date(Math.floor(Date.now() / 1000) * 1000);
const WINDOW: { projectId: ObjectID; since: Date; until: Date } = {
  projectId: new ObjectID("0192f1a0-0000-7000-8000-000000012254"),
  since: new Date(NOW.getTime() - 60 * MINUTE),
  until: NOW,
};
const PROJECT_ID: ObjectID = WINDOW.projectId;
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012255",
);

// The busiest service, its rows typed OpenTelemetry.
const CHECKOUT: string = "0192f1a0-0000-7000-8000-00000001225a";
// A service whose rows are from before the type column: typed ''.
const BILLING: string = "0192f1a0-0000-7000-8000-00000001225b";
// A service whose spans are all AI calls.
const ASSISTANT: string = "0192f1a0-0000-7000-8000-00000001225c";
// A company AI tool, whose conversations are restricted.
const AI_TOOL: string = "0192f1a0-0000-7000-8000-00000001225d";
// Two RUM applications, with as many rows as each other.
const WEB_APP: string = "0192f1a0-0000-7000-8000-00000001225e";
const MOBILE_APP: string = "0192f1a0-0000-7000-8000-00000001225f";
// A Host: neither a service nor a RUM application.
const HOST: string = "0192f1a0-0000-7000-8000-000000012260";

const EMAIL: string = "jordan.ellis@acmecorp.io";
const RUM_EMAIL: string = "mia.chen@acmecorp.io";

let client: ClickHouseClient;
let statements: Array<Statement> = [];

function inDatabase(statement: Statement): {
  query: string;
  query_params: Record<string, unknown>;
} {
  return {
    query: statement.query.split(`${defaultDatabase}.`).join(`${database}.`),
    query_params: statement.query_params,
  };
}

async function run(statement: Statement): Promise<Array<JSONObject>> {
  const result: { json: () => Promise<unknown> } = await client.query({
    ...inDatabase(statement),
    format: "JSON",
  });

  return ((await result.json()) as { data: Array<JSONObject> }).data;
}

function at(time: Date): string {
  return time.toISOString().replace("T", " ").replace("Z", "");
}

function retentionFrom(days: number): string {
  return at(new Date(NOW.getTime() + days * 24 * 60 * MINUTE)).slice(0, 19);
}

interface RowData {
  owner: string;
  // An owner type; null is a row typed NULL.
  type: string | null;
  count: number;
  minutesAgo?: number | undefined;
  projectId?: ObjectID | undefined;
  // Days from now its retention ends; negative is past it.
  retentionDays?: number | undefined;
  isLlmSpan?: boolean | undefined;
  attributes?: Record<string, string> | undefined;
}

let rowNumber: number = 0;

function common(data: RowData, index: number): JSONObject {
  rowNumber++;

  return {
    projectId: (data.projectId || PROJECT_ID).toString(),
    primaryEntityId: data.owner,
    primaryEntityType: data.type,
    retentionDate: retentionFrom(data.retentionDays ?? 15),
    attributes: data.attributes || { "http.method": "GET" },
    _id: `0192f1a0-0000-7000-8000-${String(rowNumber).padStart(12, "0")}`,
    // Each row a second apart, so the newest are told apart.
    minutesAgo: (data.minutesAgo ?? 10) + index / 60,
  };
}

function logRows(data: RowData): Array<JSONObject> {
  return Array.from({ length: data.count }, (_: unknown, index: number) => {
    const row: JSONObject = common(data, index);
    const time: Date = new Date(
      NOW.getTime() - (row["minutesAgo"] as number) * MINUTE,
    );
    delete row["minutesAgo"];

    return {
      ...row,
      time: at(time),
      severityText: "Info",
      body: "Handled the request",
    };
  });
}

function spanRows(data: RowData): Array<JSONObject> {
  return Array.from({ length: data.count }, (_: unknown, index: number) => {
    const row: JSONObject = common(data, index);
    const time: Date = new Date(
      NOW.getTime() - (row["minutesAgo"] as number) * MINUTE,
    );
    delete row["minutesAgo"];

    return {
      ...row,
      startTime: at(time),
      endTime: at(new Date(time.getTime() + 20)),
      traceId: `4bf92f3577b34da6a3ce929d${String(rowNumber).padStart(8, "0")}`,
      spanId: `00f067aa${String(rowNumber).padStart(8, "0")}`,
      name: data.isLlmSpan ? "chat claude-opus" : "GET /cart",
      isLlmSpan: data.isLlmSpan === true,
    };
  });
}

const LOGS: Array<JSONObject> = [
  ...logRows({ owner: CHECKOUT, type: "OpenTelemetry", count: 5 }),
  // The busiest service's one line with an email in it.
  ...logRows({
    owner: CHECKOUT,
    type: "OpenTelemetry",
    count: 1,
    minutesAgo: 5,
    attributes: { "user.email": EMAIL },
  }),
  ...logRows({ owner: BILLING, type: "", count: 4 }),
  // Typed NULL: neither a service's nor an application's, by either read.
  ...logRows({ owner: BILLING, type: null, count: 2 }),
  ...logRows({ owner: WEB_APP, type: "RealUserMonitor", count: 5 }),
  ...logRows({ owner: MOBILE_APP, type: "RealUserMonitor", count: 5 }),
  ...logRows({ owner: HOST, type: "Host", count: 9 }),
  // Outside the window, past retention, another project's.
  ...logRows({
    owner: CHECKOUT,
    type: "OpenTelemetry",
    count: 3,
    minutesAgo: 120,
  }),
  ...logRows({
    owner: WEB_APP,
    type: "RealUserMonitor",
    count: 2,
    retentionDays: -1,
  }),
  ...logRows({
    owner: CHECKOUT,
    type: "OpenTelemetry",
    count: 7,
    projectId: OTHER_PROJECT_ID,
  }),
];

const SPANS: Array<JSONObject> = [
  ...spanRows({ owner: CHECKOUT, type: "OpenTelemetry", count: 8 }),
  ...spanRows({
    owner: CHECKOUT,
    type: "OpenTelemetry",
    count: 2,
    isLlmSpan: true,
  }),
  ...spanRows({ owner: BILLING, type: "", count: 3 }),
  ...spanRows({
    owner: ASSISTANT,
    type: "OpenTelemetry",
    count: 4,
    isLlmSpan: true,
  }),
  ...spanRows({
    owner: AI_TOOL,
    type: "OpenTelemetry",
    count: 5,
    isLlmSpan: true,
  }),
  ...spanRows({ owner: AI_TOOL, type: "OpenTelemetry", count: 1 }),
  ...spanRows({ owner: WEB_APP, type: "RealUserMonitor", count: 5 }),
  // A RUM application's span with an email in it.
  ...spanRows({
    owner: WEB_APP,
    type: "RealUserMonitor",
    count: 1,
    minutesAgo: 5,
    attributes: { "enduser.email": RUM_EMAIL },
  }),
  // A RUM application's spans are its own, AI call or not.
  ...spanRows({
    owner: WEB_APP,
    type: "RealUserMonitor",
    count: 1,
    isLlmSpan: true,
  }),
  ...spanRows({ owner: HOST, type: "Host", count: 5 }),
  ...spanRows({
    owner: BILLING,
    type: "",
    count: 4,
    minutesAgo: 120,
  }),
  ...spanRows({
    owner: ASSISTANT,
    type: "OpenTelemetry",
    count: 3,
    isLlmSpan: true,
    retentionDays: -1,
  }),
  ...spanRows({
    owner: WEB_APP,
    type: "RealUserMonitor",
    count: 6,
    projectId: OTHER_PROJECT_ID,
  }),
];

type Exclusions = Partial<Record<TelemetrySampleSource, Array<string>>>;

// Each source's owners, from the one read of its table.
async function listedTogether(
  sources: ReadonlyArray<TelemetrySampleSource>,
  limit: number,
  excluded: Exclusions,
): Promise<Map<TelemetrySampleSource, Array<JSONObject>>> {
  return splitOwnersBySource(
    await run(
      buildTelemetryOwnersOfTableStatement({
        ...WINDOW,
        sources: sources.map(
          (
            source: TelemetrySampleSource,
          ): {
            source: TelemetrySampleSource;
            excludedOwnerIds: Array<string>;
          } => {
            return { source, excludedOwnerIds: excluded[source] || [] };
          },
        ),
        limit,
      }),
    ),
    [...sources],
  );
}

// A source's owners, from its own listing.
async function listedAlone(
  source: TelemetrySampleSource,
  limit: number,
  excluded: Exclusions,
): Promise<Array<JSONObject>> {
  return await run(
    buildTelemetryOwnersStatement({
      ...WINDOW,
      source,
      excludedOwnerIds: excluded[source] || [],
      limit,
    }),
  );
}

function options(): ContentScanOptions {
  return {
    limits: {
      maxObjects: 2000,
      maxBytesPerObject: 65536,
      maxBytesTotal: 52428800,
      maxRowsPerTable: 1000,
      maxTables: 200,
      deadline: new Date(Date.now() + 60 * 60 * 1000),
    },
    customDetectors: [],
    extraHints: [],
    disabledDataTypeIds: new Set(),
    allowedValues: new Set(),
    exclusions: [],
    fingerprintKey: "test-key",
  };
}

function named<T extends Service | RumApplication>(
  model: T,
  id: string,
  name: string,
): T {
  model._id = id;
  model.name = name;
  return model;
}

function listingsOn(table: string): Array<Statement> {
  return statements.filter((statement: Statement): boolean => {
    return (
      statement.query.includes(" AS records FROM ") &&
      !statement.query.includes(" AS newestMinutePoints, ") &&
      statement.query.includes(`.${table} `)
    );
  });
}

// What each store is, and what its read log says it read.
function storesOf(scans: Array<TelemetryStoreScan>): Array<string> {
  return scans
    .map((item: TelemetryStoreScan): string => {
      return `${item.kind} ${item.serviceId}: ${item.result.readLog
        .map((line: string): string => {
          // The read log names the window; the counts are what is compared.
          return line.replace(/ written .*$/, " written");
        })
        .join(" | ")}`;
    })
    .sort();
}

integration(
  "each table's owners, listed in one read, in a real ClickHouse",
  () => {
    beforeAll(async (): Promise<void> => {
      // The real ClickHouse HTTP client needs Node timers with unref().
      jest.spyOn(globalThis, "setTimeout").mockImplementation(nodeSetTimeout);
      jest
        .spyOn(globalThis, "clearTimeout")
        .mockImplementation(nodeClearTimeout);

      const url: URL = new URL(endpoint!);

      if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
        throw new Error(
          "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
        );
      }

      // The credentials the URL names, as CI writes it; else config.env's.
      client = createClient({
        url: `${url.protocol}//${url.host}`,
        username:
          decodeURIComponent(url.username) ||
          process.env["CLICKHOUSE_USER"] ||
          "default",
        password: url.username
          ? decodeURIComponent(url.password)
          : process.env["CLICKHOUSE_PASSWORD"] || "",
        request_timeout: 300000,
      });

      await client.command({ query: `CREATE DATABASE ${database}` });

      // The tables the scan reads, with the models' own columns and skip indexes.
      for (const modelType of [
        Log,
        Span,
        ExceptionInstance,
        RumSession,
        Metric,
      ] as Array<{ new (): AnalyticsBaseModel }>) {
        const model: AnalyticsBaseModel = new modelType();
        const columns: Statement = new StatementGenerator<AnalyticsBaseModel>({
          modelType,
          database: {
            getDatasourceOptions: (): { database: string } => {
              return { database };
            },
          } as unknown as ClickhouseDatabase,
        }).toColumnsCreateStatement(model.tableColumns);

        await client.command({
          query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")})`,
          query_params: columns.query_params,
        });
      }

      await client.insert({
        table: `${database}.${new Log().tableName}`,
        format: "JSONEachRow",
        values: LOGS,
      });
      await client.insert({
        table: `${database}.${new Span().tableName}`,
        format: "JSONEachRow",
        values: SPANS,
      });

      // Every read the scan makes, against this database.
      jest
        .spyOn(AnalyticsDatabaseService.prototype, "executeQuery")
        .mockImplementation((async (statement: Statement): Promise<Results> => {
          statements.push(statement);

          const data: Array<JSONObject> = await run(statement);

          return {
            json: (): Promise<unknown> => {
              return Promise.resolve({ data });
            },
          } as unknown as Results;
        }) as never);
      jest
        .spyOn(LlmConversationPrivacy, "getRestrictedServiceIds")
        .mockResolvedValue([AI_TOOL]);
      jest
        .spyOn(ServiceService, "findBy")
        .mockResolvedValue([
          named(new Service(), CHECKOUT, "checkout"),
          named(new Service(), BILLING, "billing"),
          named(new Service(), ASSISTANT, "assistant"),
          named(new Service(), AI_TOOL, "Claude Enterprise"),
        ] as never);
      // The metrics rollup is not here: its read fails, and is logged.
      jest.spyOn(logger, "warn").mockImplementation((): void => {});
    });

    beforeEach(() => {
      statements = [];
      jest
        .spyOn(RumApplicationService, "findBy")
        .mockResolvedValue([
          named(new RumApplication(), WEB_APP, "storefront-web"),
          named(new RumApplication(), MOBILE_APP, "storefront-ios"),
        ] as never);
    });

    afterAll(async (): Promise<void> => {
      if (client) {
        try {
          await client.command({
            query: `DROP DATABASE IF EXISTS ${database}`,
          });
        } finally {
          await client.close();
        }
      }

      jest.restoreAllMocks();
    });

    test("the fixture: each source's own listing tells every kind of row apart", async () => {
      const none: Exclusions = {};

      expect(await listedAlone(TelemetrySampleSource.Logs, 200, none)).toEqual([
        { ownerId: CHECKOUT, records: 6 },
        { ownerId: BILLING, records: 4 },
      ]);
      // As many rows each: the lower id first.
      expect(
        await listedAlone(TelemetrySampleSource.RumLogs, 200, none),
      ).toEqual([
        { ownerId: WEB_APP, records: 5 },
        { ownerId: MOBILE_APP, records: 5 },
      ]);
      expect(
        await listedAlone(TelemetrySampleSource.Traces, 200, none),
      ).toEqual([
        { ownerId: CHECKOUT, records: 8 },
        { ownerId: BILLING, records: 3 },
        { ownerId: AI_TOOL, records: 1 },
      ]);
      expect(
        await listedAlone(TelemetrySampleSource.AiConversations, 200, none),
      ).toEqual([
        { ownerId: AI_TOOL, records: 5 },
        { ownerId: ASSISTANT, records: 4 },
        { ownerId: CHECKOUT, records: 2 },
      ]);
      expect(
        await listedAlone(TelemetrySampleSource.RumSpans, 200, none),
      ).toEqual([{ ownerId: WEB_APP, records: 7 }]);
    });

    const EXCLUSIONS: Array<{ name: string; excluded: Exclusions }> = [
      { name: "no owner left out", excluded: {} },
      {
        name: "the restricted AI tool left out of the services' spans",
        excluded: { [TelemetrySampleSource.Traces]: [AI_TOOL] },
      },
      {
        name: "an owner of each source left out",
        excluded: {
          [TelemetrySampleSource.Logs]: [BILLING],
          [TelemetrySampleSource.RumLogs]: [WEB_APP],
          [TelemetrySampleSource.Traces]: [AI_TOOL, CHECKOUT],
          [TelemetrySampleSource.AiConversations]: [ASSISTANT],
          [TelemetrySampleSource.RumSpans]: [WEB_APP],
        },
      },
      {
        name: "another source's owners left out, which leave this one's alone",
        excluded: {
          [TelemetrySampleSource.Logs]: [WEB_APP, MOBILE_APP],
          [TelemetrySampleSource.RumLogs]: [CHECKOUT, BILLING],
          [TelemetrySampleSource.Traces]: [WEB_APP, ASSISTANT],
          [TelemetrySampleSource.AiConversations]: [WEB_APP, BILLING],
          [TelemetrySampleSource.RumSpans]: [CHECKOUT, AI_TOOL],
        },
      },
    ];

    for (const group of SOURCES_LISTED_TOGETHER) {
      for (const { name, excluded } of EXCLUSIONS) {
        test(`${group.join(", ")}, ${name}: each source's owners in the one read are its own listing's, at every limit`, async () => {
          for (const limit of [200, 2, 1]) {
            const together: Map<
              TelemetrySampleSource,
              Array<JSONObject>
            > = await listedTogether(group, limit, excluded);

            expect(Array.from(together.keys())).toEqual(group);

            for (const source of group) {
              expect({ source, limit, owners: together.get(source) }).toEqual({
                source,
                limit,
                owners: await listedAlone(source, limit, excluded),
              });
            }
          }
        });
      }
    }

    test("a project with no rows in the window: an empty listing for every source", async () => {
      for (const group of SOURCES_LISTED_TOGETHER) {
        const rows: Array<JSONObject> = await run(
          buildTelemetryOwnersOfTableStatement({
            projectId: new ObjectID("0192f1a0-0000-7000-8000-000000012256"),
            since: WINDOW.since,
            until: WINDOW.until,
            sources: group.map(
              (
                source: TelemetrySampleSource,
              ): {
                source: TelemetrySampleSource;
                excludedOwnerIds: Array<string>;
              } => {
                return { source, excludedOwnerIds: [] };
              },
            ),
            limit: 200,
          }),
        );

        expect(rows).toEqual([]);
      }
    });

    test("the scan lists each table once", async () => {
      await scanProjectTelemetry({
        projectId: PROJECT_ID,
        sampleSize: 100,
        since: WINDOW.since,
        options: options(),
      });

      expect(listingsOn("LogItemV3")).toHaveLength(1);
      expect(listingsOn("SpanItemV3")).toHaveLength(1);
      expect(listingsOn("ExceptionItemV3")).toHaveLength(1);
      expect(listingsOn("RumSessionV1")).toHaveLength(1);
    });

    test("and reads the stores it read before: each source's own owners, their counts, their newest records", async () => {
      const scans: Array<TelemetryStoreScan> = await scanProjectTelemetry({
        projectId: PROJECT_ID,
        sampleSize: 100,
        since: WINDOW.since,
        options: options(),
      });

      expect(storesOf(scans)).toEqual(
        [
          `${DataStoreKind.TelemetryLogs} ${CHECKOUT}: service "checkout" (${CHECKOUT}): read the 6 newest logs of the 6 written`,
          `${DataStoreKind.TelemetryLogs} ${BILLING}: service "billing" (${BILLING}): read the 4 newest logs of the 4 written`,
          `${DataStoreKind.TelemetryTraces} ${CHECKOUT}: service "checkout" (${CHECKOUT}): read the 8 newest spans of the 8 written`,
          `${DataStoreKind.TelemetryTraces} ${BILLING}: service "billing" (${BILLING}): read the 3 newest spans of the 3 written`,
          `${DataStoreKind.TelemetryAiConversations} ${CHECKOUT}: service "checkout" (${CHECKOUT}): read the 2 newest AI calls of the 2 written`,
          `${DataStoreKind.TelemetryAiConversations} ${ASSISTANT}: service "assistant" (${ASSISTANT}): read the 4 newest AI calls of the 4 written`,
          // Restricted: listed, never read.
          `${DataStoreKind.TelemetryAiConversations} ${AI_TOOL}: `,
          `${DataStoreKind.TelemetrySessionReplays} ${WEB_APP}: RUM application "storefront-web" (${WEB_APP}): read the 5 newest logs of the 5 written | RUM application "storefront-web" (${WEB_APP}): read the 7 newest spans of the 7 written`,
          `${DataStoreKind.TelemetrySessionReplays} ${MOBILE_APP}: RUM application "storefront-ios" (${MOBILE_APP}): read the 5 newest logs of the 5 written`,
        ].sort(),
      );

      const found: (kind: DataStoreKind, owner: string) => Array<string> = (
        kind: DataStoreKind,
        owner: string,
      ): Array<string> => {
        return scans
          .find((item: TelemetryStoreScan): boolean => {
            return item.kind === kind && item.serviceId === owner;
          })!
          .result.locations.map((location: { location: string }): string => {
            return location.location;
          });
      };

      // What each store's sample held is its own.
      expect(found(DataStoreKind.TelemetryLogs, CHECKOUT)).toContain(
        "attributes.user.email",
      );
      expect(found(DataStoreKind.TelemetryLogs, BILLING)).not.toContain(
        "attributes.user.email",
      );
      expect(found(DataStoreKind.TelemetrySessionReplays, WEB_APP)).toContain(
        "spans.attributes.enduser.email",
      );
      expect(
        found(DataStoreKind.TelemetrySessionReplays, MOBILE_APP),
      ).not.toContain("spans.attributes.enduser.email");
    });

    test("a project with no RUM application lists none of its RUM telemetry, and reads its services' stores as before", async () => {
      jest
        .spyOn(RumApplicationService, "findBy")
        .mockResolvedValue([] as never);

      const scans: Array<TelemetryStoreScan> = await scanProjectTelemetry({
        projectId: PROJECT_ID,
        sampleSize: 100,
        since: WINDOW.since,
        options: options(),
      });

      expect(
        statements.filter((statement: Statement): boolean => {
          return (
            Object.values(statement.query_params).includes("RealUserMonitor") ||
            statement.query.includes("RumSessionV1")
          );
        }),
      ).toEqual([]);
      expect(listingsOn("LogItemV3")).toHaveLength(1);
      expect(listingsOn("SpanItemV3")).toHaveLength(1);
      expect(
        scans
          .map((item: TelemetryStoreScan): string => {
            return `${item.kind} ${item.serviceId}`;
          })
          .sort(),
      ).toEqual(
        [
          `${DataStoreKind.TelemetryLogs} ${CHECKOUT}`,
          `${DataStoreKind.TelemetryLogs} ${BILLING}`,
          `${DataStoreKind.TelemetryTraces} ${CHECKOUT}`,
          `${DataStoreKind.TelemetryTraces} ${BILLING}`,
          `${DataStoreKind.TelemetryAiConversations} ${CHECKOUT}`,
          `${DataStoreKind.TelemetryAiConversations} ${ASSISTANT}`,
          `${DataStoreKind.TelemetryAiConversations} ${AI_TOOL}`,
        ].sort(),
      );
    });
  },
);
