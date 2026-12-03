import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import SecurityEvent from "Common/Models/AnalyticsModels/SecurityEvent";
import ThreatIntelIndicator from "Common/Models/AnalyticsModels/ThreatIntelIndicator";
import ThreatIntelFeed from "Common/Models/DatabaseModels/ThreatIntelFeed";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import { ClickHouseSettings } from "Common/Server/Services/AnalyticsDatabaseService";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import {
  SQL,
  Statement,
} from "Common/Server/Utils/AnalyticsDatabase/Statement";
import AnalyticsTableEngine from "Common/Types/AnalyticsDatabase/AnalyticsTableEngine";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import NormalizedSecurityEvent from "Common/Types/SecurityEvent/NormalizedSecurityEvent";
import {
  ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE,
  ENRICHMENT_MATCHED_ATTRIBUTE,
} from "Common/Types/SecurityEvent/ThreatIntelConstants";
import ThreatIntelFeedType from "Common/Types/SecurityEvent/ThreatIntelFeedType";
import { DETECTION_FINDING_CLASS_UID } from "Common/Types/SecurityEvent/DetectionFindingConstants";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * ------------------------------------------------------------------
 * ADDRESS RANGES AS THREAT INTEL, AGAINST A REAL CLICKHOUSE (#11518).
 *
 * A list line such as "198.51.100.0/24" - CrowdSec's Console sends one for
 * every run of banned addresses once its IP aggregation is on - and a TAXII
 * indicator of a range were skipped: the list counted the line as
 * unsupported, and the pattern was either refused (ISSUBSET) or kept as
 * the text no single address ever equals. Now the range is kept as a
 * range, and an address inside it is matched by it: by the matcher every
 * minute, and by the tagging of events as they arrive.
 *
 * This suite runs both through their production paths against tables
 * built from the real models: a list feed polled from a fake download, a
 * TAXII collection polled from a fake server, the matcher's join over
 * events at each edge of each range - the first address and the last, and
 * the ones just outside - in both families, and the enricher's lookup. All
 * of it twice: under ClickHouse's current analyzer and its older one.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server,
 * credentials in the URL (ThreatIntelClickhouse.test.ts says how). The
 * suite creates and drops only its own uniquely named database.
 * ------------------------------------------------------------------
 */

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

import logger from "Common/Server/Utils/Logger";
import OTelIngestService, {
  TelemetryServiceMetadata,
} from "Common/Server/Services/OpenTelemetryIngestService";
import SecurityEventService from "Common/Server/Services/SecurityEventService";
import ThreatIntelFeedService from "Common/Server/Services/ThreatIntelFeedService";
import TableColumnType from "Common/Types/AnalyticsDatabase/TableColumnType";
import { indicatorCondition } from "Common/Server/Utils/SecurityCase/Context/SecurityCaseMatches";
import SecurityCaseIngest, {
  SecurityDetectionSignal,
} from "Common/Server/Utils/SecurityCase/SecurityCaseIngest";
import SecurityEntityRiskRecorder from "Common/Server/Utils/SecurityEvent/EntityRisk/SecurityEntityRiskRecorder";
import { SecurityRiskFinding } from "Common/Server/Utils/SecurityEvent/EntityRisk/SecurityEntityRiskFindings";
import ThreatIntelMatcher, {
  ThreatIntelMatchResult,
} from "Common/Server/Utils/SecurityEvent/ThreatIntel/ThreatIntelMatcher";
import {
  SecurityDetectionMatchedEvent,
  SecurityDetectionMatchedEvents,
} from "Common/Types/SecurityCase/SecurityDetectionMatchedEvents";
import {
  SecurityEntity,
  SecurityEntityType,
} from "Common/Types/SecurityCase/SecurityEntity";
import ThreatIntelIndicatorService, {
  ActiveIndicator,
  FindIndicatorMatchesData,
  IndicatorMatchGroup,
  WindowObservables,
} from "Common/Server/Services/ThreatIntelIndicatorService";
import GlobalCache from "Common/Server/Infrastructure/GlobalCache";
import type { SpyInstance } from "jest-mock";
import ThreatIntelEnricher from "Common/Server/Utils/SecurityEvent/ThreatIntel/ThreatIntelEnricher";
import ThreatIntelFeedPoller, {
  FeedPollResult,
} from "Common/Server/Utils/SecurityEvent/ThreatIntel/ThreatIntelFeedPoller";
import ThreatIntelListSource, {
  ListFeedPollResult,
} from "Common/Server/Utils/SecurityEvent/ThreatIntel/ThreatIntelListSource";
import TaxiiClient, {
  TaxiiObjectsPage,
} from "Common/Server/Utils/SecurityEvent/ThreatIntel/TaxiiClient";
import {
  DataSourceHttpRequest,
  DataSourceHttpResponse,
} from "Common/Server/Utils/DataSource/HttpFetch";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(240000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `threat_intel_ranges_test_${process.pid}_${Date.now()}`;

const MINUTE: number = 60 * 1000;

// The list, as CrowdSec's Console serves one with IP aggregation on.
const LIST_RANGE_V4: string = "198.51.100.0/24";
const LIST_RANGE_V6: string = "2001:db8:abcd::/48";
const LIST_ADDRESS: string = "203.0.113.7";
const WIDE_RANGE: string = "10.0.0.0/8";
const NARROW_RANGE: string = "10.20.0.0/16";

const LIST_TEXT: string = [
  "# CrowdSec Console Raw IP List",
  LIST_RANGE_V4,
  LIST_RANGE_V6,
  LIST_ADDRESS,
  WIDE_RANGE,
  NARROW_RANGE,
].join("\n");

// A TAXII collection's ranges, written each way STIX writes one.
const TAXII_RANGE_V4: string = "192.0.2.0/25";
const TAXII_RANGE_V6: string = "2001:db8:beef::/48";
const TAXII_IDS: { subset: string; equality: string } = {
  subset: "indicator--0a1b2c3d-4e5f-4061-8172-839405a6b7c8",
  equality: "indicator--1b2c3d4e-5f60-4172-8283-9405a6b7c8d9",
};

function feedOf(data: {
  projectId: ObjectID;
  feedId: ObjectID;
  feedType: ThreatIntelFeedType;
  name: string;
}): ThreatIntelFeed {
  const feed: ThreatIntelFeed = new ThreatIntelFeed();
  feed._id = data.feedId.toString();
  feed.projectId = data.projectId;
  feed.name = data.name;
  feed.feedType = data.feedType;
  feed.listUrl = "https://lists.example.com/crowdsec.txt";
  feed.apiRootUrl = "https://taxii.example.com/api1/";
  feed.collectionId = "91a7b528-80eb-42ed-a74d-c6fbd5a26116";
  feed.indicatorConfidence = 80;
  feed.minimumConfidence = 0;
  feed.pollIntervalInMinutes = 60;
  return feed;
}

// A download that answers with the list's text.
function serving(
  text: string,
): (request: DataSourceHttpRequest) => Promise<DataSourceHttpResponse> {
  return (): Promise<DataSourceHttpResponse> => {
    return Promise.resolve({ statusCode: 200, bodyText: text, bodyJson: null });
  };
}

function stixIndicator(data: {
  id: string;
  pattern: string;
  confidence: number;
}): JSONObject {
  return {
    type: "indicator",
    spec_version: "2.1",
    id: data.id,
    pattern: data.pattern,
    pattern_type: "stix",
    created: "2026-09-01T00:00:00.000Z",
    modified: "2026-09-01T00:00:00.000Z",
    valid_from: "2026-01-01T00:00:00.000Z",
    valid_until: "2099-01-01T00:00:00.000Z",
    confidence: data.confidence,
    labels: ["malicious-activity"],
    name: `Range ${data.id.slice(-4)}`,
  };
}

function taxiiServing(objects: Array<JSONObject>): TaxiiClient {
  const page: TaxiiObjectsPage = {
    objects: objects,
    more: false,
    next: undefined,
    dateAddedLast: undefined,
  } as unknown as TaxiiObjectsPage;

  return {
    fetchIndicatorObjects: (): Promise<TaxiiObjectsPage> => {
      return Promise.resolve(page);
    },
  } as unknown as TaxiiClient;
}

// The model's columns under a plain engine, as ThreatIntelClickhouse.test.ts builds them.
async function createTable(
  client: ClickhouseClient,
  clickhouse: ClickhouseDatabase,
  modelType: { new (): AnalyticsBaseModel },
  databaseName: string = database,
): Promise<void> {
  const model: AnalyticsBaseModel = new modelType();
  const generator: StatementGenerator<AnalyticsBaseModel> =
    new StatementGenerator<AnalyticsBaseModel>({
      modelType: modelType,
      database: clickhouse,
    });
  const columns: Statement = generator.toColumnsCreateStatement(
    model.tableColumns,
  );
  const engine: string =
    model.tableEngine === AnalyticsTableEngine.ReplacingMergeTree
      ? "ReplacingMergeTree(version)"
      : "MergeTree";

  await client.command({
    query: `CREATE TABLE ${databaseName}.${model.tableName} (${columns.query}) ENGINE = ${engine} PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")})`,
    query_params: columns.query_params,
  });
}

interface Connection {
  name: string;
  database: ClickhouseDatabase;
  client: ClickhouseClient;
}

type ConnectableService = {
  database: ClickhouseDatabase;
  databaseClient: ClickhouseClient | null;
  ingestDatabase: ClickhouseDatabase;
  ingestDatabaseClient: ClickhouseClient | null;
};

const services: Array<ConnectableService> = [
  ThreatIntelIndicatorService as unknown as ConnectableService,
  SecurityEventService as unknown as ConnectableService,
];

function useConnection(connection: Connection): void {
  for (const service of services) {
    service.database = connection.database;
    service.databaseClient = connection.client;
    service.ingestDatabase = connection.database;
    service.ingestDatabaseClient = connection.client;
  }
}

async function readJson<T>(
  client: ClickhouseClient,
  query: string,
): Promise<Array<T>> {
  const result: { json: () => Promise<unknown> } = await client.query({
    query: query,
    format: "JSONEachRow",
  });

  return (await result.json()) as Array<T>;
}

function eventRow(data: {
  projectId: ObjectID;
  time: Date;
  observables: Array<string>;
  message: string;
}): JSONObject {
  return {
    _id: ObjectID.generate().toString(),
    projectId: data.projectId.toString(),
    primaryEntityId: ObjectID.generate().toString(),
    primaryEntityType: ServiceType.OpenTelemetry,
    time: OneUptimeDate.toClickhouseDateTime64(data.time),
    createdAt: OneUptimeDate.toClickhouseDateTime(data.time),
    eventUid: ObjectID.generate().toString(),
    classUid: 4001,
    className: "Network Activity",
    message: data.message,
    observables: data.observables,
    retentionDate: OneUptimeDate.toClickhouseDateTime(
      OneUptimeDate.addRemoveDays(OneUptimeDate.getCurrentDate(), 30),
    ),
  };
}

// What a match says, in one line a test can compare.
function describeMatch(match: IndicatorMatchGroup): string {
  return `${match.indicatorValue} (${match.indicatorType}, ${match.confidence}) in ${match.matchCount} event${match.matchCount === 1 ? "" : "s"}`;
}

// The addresses each range's match names, in one line a test can compare.
function describeRangeAddresses(
  matches: Array<IndicatorMatchGroup>,
): Array<string> {
  return matches
    .filter((match: IndicatorMatchGroup): boolean => {
      return Boolean(match.rangeAddresses);
    })
    .map((match: IndicatorMatchGroup): string => {
      return `${match.indicatorValue}: ${[...(match.rangeAddresses || [])].sort().join(", ")}`;
    })
    .sort();
}

// One stored version of an indicator, as a poll writes one.
function indicatorRow(data: {
  projectId: ObjectID;
  feedId: ObjectID;
  type: string;
  value: string;
  confidence: number;
  stixId?: string;
  revoked?: boolean;
  version?: number;
  validFrom?: string;
  validUntil?: string;
}): JSONObject {
  return {
    _id: ObjectID.generate().toString(),
    createdAt: OneUptimeDate.toClickhouseDateTime(
      OneUptimeDate.getCurrentDate(),
    ),
    projectId: data.projectId.toString(),
    feedId: data.feedId.toString(),
    feedName: "A feed of every kind",
    stixId: data.stixId || "list",
    indicatorType: data.type,
    indicatorValue: data.value,
    indicatorName: "",
    confidence: data.confidence,
    stixLabels: [],
    validFrom: data.validFrom || "2026-01-01 00:00:00.000000000",
    validUntil: data.validUntil || "2099-01-01 00:00:00.000000000",
    revoked: data.revoked || false,
    version: data.version || 1,
    retentionDate: "2099-01-02 00:00:00",
  };
}

// What a check did: the rows its statements read, the statements, and its answer.
interface CheckReading<T> {
  rows: number;
  statements: Array<string>;
  result: T;
}

/*
 * What a check read, every statement of it together: the rows
 * system.query_log says each statement read, as the server counts them.
 */
async function readingOf<T>(
  client: ClickhouseClient,
  check: () => Promise<T>,
): Promise<CheckReading<T>> {
  const queryIds: Array<string> = [];
  const statements: Array<string> = [];
  const execute: typeof ThreatIntelIndicatorService.executeQuery =
    ThreatIntelIndicatorService.executeQuery.bind(ThreatIntelIndicatorService);
  const spy: SpyInstance<typeof ThreatIntelIndicatorService.executeQuery> = jest
    .spyOn(ThreatIntelIndicatorService, "executeQuery")
    .mockImplementation(
      (
        statement: Parameters<
          typeof ThreatIntelIndicatorService.executeQuery
        >[0],
        options?: Parameters<
          typeof ThreatIntelIndicatorService.executeQuery
        >[1],
      ): ReturnType<typeof ThreatIntelIndicatorService.executeQuery> => {
        const queryId: string = `threat-intel-check-${ObjectID.generate().toString()}`;

        queryIds.push(queryId);
        statements.push(
          typeof statement === "string" ? statement : statement.query,
        );

        return execute(statement, { ...options, queryId });
      },
    );

  let result: T;

  try {
    result = await check();
  } finally {
    spy.mockRestore();
  }

  // The ids are the suite's own: letters, digits and dashes.
  const logged: string = `SELECT sum(read_rows) AS rows, count() AS reads FROM system.query_log WHERE type = 'QueryFinish' AND is_initial_query AND query_id IN (${
    queryIds
      .map((queryId: string): string => {
        return `'${queryId}'`;
      })
      .join(", ") || "''"
  })`;

  let row: { rows: string; reads: string } | undefined = undefined;

  // A statement's entry can land a moment after its answer: asked again until each one's has.
  for (let attempt: number = 0; attempt < 50; attempt++) {
    await client.command({ query: "SYSTEM FLUSH LOGS" });

    [row] = await readJson<{ rows: string; reads: string }>(client, logged);

    if (Number(row?.reads) === queryIds.length) {
      break;
    }

    await new Promise<void>((resolve: () => void): void => {
      setTimeout(resolve, 100);
    });
  }

  expect(Number(row!.reads)).toBe(queryIds.length);

  return { rows: Number(row!.rows), statements, result };
}

// Whether a statement reads the indicators at all.
function readsIndicators(statement: string): boolean {
  return statement.includes(`.${new ThreatIntelIndicator().tableName}`);
}

integration("threat intel address ranges against ClickHouse (#11518)", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  let options: ClickHouseClientConfigOptions;
  const connections: Array<Connection> = [];
  const originals: Array<ConnectableService> = [];
  const waitForAsyncInsert: string | undefined =
    process.env["TELEMETRY_WAIT_FOR_ASYNC_INSERT"];

  beforeAll(async (): Promise<void> => {
    const url: URL = new URL(endpoint!);

    if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
      throw new Error(
        "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
      );
    }

    options = {
      url: `${url.protocol}//${url.host}`,
      username: decodeURIComponent(url.username) || "default",
      password: decodeURIComponent(url.password),
      database: database,
      request_timeout: 120000,
    };

    clickhouse = new ClickhouseDatabase(options);
    client = await clickhouse.connect(options);

    await createTable(client, clickhouse, ThreatIntelIndicator);
    await createTable(client, clickhouse, SecurityEvent);

    connections.push({
      name: "the current analyzer",
      database: clickhouse,
      client: client,
    });

    const [setting] = await readJson<{ name: string }>(
      client,
      "SELECT name FROM system.settings WHERE name IN ('enable_analyzer', 'allow_experimental_analyzer') ORDER BY name = 'enable_analyzer' DESC LIMIT 1",
    );

    if (setting) {
      const olderOptions: ClickHouseClientConfigOptions = {
        ...options,
        clickhouse_settings: { [setting.name]: 0 } as ClickHouseSettings,
      };
      const olderDatabase: ClickhouseDatabase = new ClickhouseDatabase(
        olderOptions,
      );

      connections.push({
        name: "the older analyzer",
        database: olderDatabase,
        client: await olderDatabase.connect(olderOptions),
      });
    }

    for (const service of services) {
      originals.push({ ...service });
    }

    process.env["TELEMETRY_WAIT_FOR_ASYNC_INSERT"] = "true";

    /*
     * Redis: the generations of the range lengths the checks remember
     * (#12239), which a poll that writes a range starts. None stored yet.
     */
    jest.spyOn(GlobalCache, "getString").mockResolvedValue(null as never);
    jest.spyOn(GlobalCache, "setString").mockResolvedValue(undefined as never);

    // Postgres: the feed row's bookkeeping, and the findings' service.
    jest
      .spyOn(ThreatIntelFeedService, "updateOneById")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(OTelIngestService, "telemetryServiceFromName")
      .mockResolvedValue({
        serviceName: "OneUptime Threat Intel",
        primaryEntityId: new ObjectID("33333333-3333-4333-8333-333333333333"),
        primaryEntityType: ServiceType.OpenTelemetry,
        dataRententionInDays: 15,
        serviceRetentionConfig: null,
        serviceRetentionInDays: null,
        projectRetentionConfig: null,
        projectRetentionInDays: 15,
      } as unknown as TelemetryServiceMetadata as never);
    // Postgres and Redis: what a check's cases and risk write; each test that reads them says so.
    jest.spyOn(SecurityCaseIngest, "recordDetections").mockResolvedValue({
      casesOpened: 0,
      detectionsAdded: 0,
      detectionsRepeated: 0,
    } as never);
    jest
      .spyOn(SecurityEntityRiskRecorder, "record")
      .mockResolvedValue({ entitiesUpdated: 0, riskCasesRaised: 0 } as never);
  });

  afterAll(async (): Promise<void> => {
    jest.restoreAllMocks();

    services.forEach((service: ConnectableService, index: number): void => {
      if (originals[index]) {
        service.database = originals[index]!.database;
        service.databaseClient = originals[index]!.databaseClient;
        service.ingestDatabase = originals[index]!.ingestDatabase;
        service.ingestDatabaseClient = originals[index]!.ingestDatabaseClient;
      }
    });

    if (waitForAsyncInsert === undefined) {
      delete process.env["TELEMETRY_WAIT_FOR_ASYNC_INSERT"];
    } else {
      process.env["TELEMETRY_WAIT_FOR_ASYNC_INSERT"] = waitForAsyncInsert;
    }

    if (client) {
      await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
    }

    for (const connection of connections) {
      await connection.database.disconnect();
    }
  });

  test("the server knows the older analyzer, so both are run", () => {
    expect(
      connections.map((connection: Connection): string => {
        return connection.name;
      }),
    ).toEqual(["the current analyzer", "the older analyzer"]);
  });

  describe.each([
    ["the current analyzer", 0],
    ["the older analyzer", 1],
  ])("through %s", (_name: string, position: number) => {
    const projectId: ObjectID = ObjectID.generate();
    const otherProjectId: ObjectID = ObjectID.generate();
    const listFeedId: ObjectID = ObjectID.generate();
    const taxiiFeedId: ObjectID = ObjectID.generate();
    let connection: Connection;
    let now: Date;

    const listFeed: () => ThreatIntelFeed = (): ThreatIntelFeed => {
      return feedOf({
        projectId,
        feedId: listFeedId,
        feedType: ThreatIntelFeedType.List,
        name: "CrowdSec Console",
      });
    };

    beforeAll(async (): Promise<void> => {
      connection = connections[position]!;
      useConnection(connection);
      ThreatIntelEnricher.clearCaches();
      jest.mocked(logger.error).mockClear();
      /*
       * Connecting to a standalone ClickHouse server logs a warning when
       * ON CLUSTER database creation falls back to local CREATE DATABASE;
       * clear setup calls so each analyzer run only watches its own queries.
       */
      jest.mocked(logger.warn).mockClear();
      now = OneUptimeDate.getCurrentDate();

      const inWindow: Date = new Date(now.getTime() - 5 * MINUTE);
      const event: (
        observables: Array<string>,
        message: string,
      ) => JSONObject = (
        observables: Array<string>,
        message: string,
      ): JSONObject => {
        return eventRow({ projectId, time: inWindow, observables, message });
      };

      await connection.client.insert({
        table: `${database}.${new SecurityEvent().tableName}`,
        format: "JSONEachRow",
        values: [
          // The IPv4 range: its first and last address, and just outside it.
          event(["198.51.100.0", "web-01"], "the range's first address"),
          event(["198.51.100.255"], "the range's last address"),
          event(["198.51.99.255"], "just below the range"),
          event(["198.51.101.0"], "just above the range"),
          // Two of the range's addresses in one event: one event.
          event(["198.51.100.10", "198.51.100.11"], "two addresses inside"),
          // An IPv4 address a dual-stack server wrote as IPv6.
          event(["::ffff:198.51.100.9"], "mapped into IPv6"),
          // The IPv6 range: its first and last address, and just outside it.
          event(["2001:db8:abcd::"], "the IPv6 range's first address"),
          event(
            ["2001:db8:abcd:ffff:ffff:ffff:ffff:ffff"],
            "the IPv6 range's last address",
          ),
          event(
            ["2001:db8:abcc:ffff:ffff:ffff:ffff:ffff"],
            "just below the IPv6 range",
          ),
          event(["2001:db8:abce::"], "just above the IPv6 range"),
          // Written in capitals: matched all the same.
          event(["2001:DB8:ABCD:12::5"], "the IPv6 range in capitals"),
          // Inside both of two nested ranges: a match of each.
          event(["10.20.30.40"], "inside both nested ranges"),
          event(["10.99.0.1"], "inside the wide range only"),
          // The list's one address, matched as it always was.
          event([LIST_ADDRESS], "the list's address"),
          // The TAXII ranges' edges.
          event(["192.0.2.127"], "the /25's last address"),
          event(["192.0.2.128"], "just past the /25"),
          event(["2001:db8:beef:1::1"], "inside the TAXII IPv6 range"),
          // Not an address at all.
          event(["198.51.100.0/24-ish", "evil.example"], "no address"),
        ],
        clickhouse_settings: { wait_for_async_insert: 1 },
      });

      // Another project's event inside the range: never this project's match.
      await connection.client.insert({
        table: `${database}.${new SecurityEvent().tableName}`,
        format: "JSONEachRow",
        values: [
          eventRow({
            projectId: otherProjectId,
            time: inWindow,
            observables: ["198.51.100.50"],
            message: "another project",
          }),
        ],
        clickhouse_settings: { wait_for_async_insert: 1 },
      });
    });

    test("a list's ranges are read as indicators, not skipped", async () => {
      const result: ListFeedPollResult = await ThreatIntelListSource.poll(
        listFeed(),
        { fetchImplementation: serving(LIST_TEXT), now },
      );

      expect(result.lines).toBe(5);
      expect(result.indicators).toBe(5);
      expect(result.unsupported).toBe(0);

      const stored: Array<{ indicatorType: string; indicatorValue: string }> =
        await readJson<{ indicatorType: string; indicatorValue: string }>(
          connection.client,
          `SELECT indicatorType, indicatorValue FROM ${database}.${new ThreatIntelIndicator().tableName} WHERE projectId = '${projectId.toString()}' AND feedId = '${listFeedId.toString()}' ORDER BY indicatorValue`,
        );

      expect(
        stored.map(
          (row: { indicatorType: string; indicatorValue: string }): string => {
            return `${row.indicatorType} ${row.indicatorValue}`;
          },
        ),
      ).toEqual([
        `ipv4-addr ${WIDE_RANGE}`,
        `ipv4-addr ${NARROW_RANGE}`,
        `ipv4-addr ${LIST_RANGE_V4}`,
        `ipv6-addr ${LIST_RANGE_V6}`,
        `ipv4-addr ${LIST_ADDRESS}`,
      ]);
    });

    test("the matcher matches the addresses inside each range, at both edges, and none outside", async () => {
      const matches: Array<IndicatorMatchGroup> =
        await ThreatIntelIndicatorService.findIndicatorMatches({
          projectId,
          feedId: listFeedId,
          startTime: new Date(now.getTime() - 30 * MINUTE),
          endTime: now,
          maxGroups: 100,
        });

      expect(matches.map(describeMatch).sort()).toEqual(
        [
          // First, last, mapped, and the event of two addresses, once.
          `${LIST_RANGE_V4} (ipv4-addr, 80) in 4 events`,
          // First, last, and the one in capitals.
          `${LIST_RANGE_V6} (ipv6-addr, 80) in 3 events`,
          `${WIDE_RANGE} (ipv4-addr, 80) in 2 events`,
          `${NARROW_RANGE} (ipv4-addr, 80) in 1 event`,
          `${LIST_ADDRESS} (ipv4-addr, 80) in 1 event`,
        ].sort(),
      );
      expect(logger.error).not.toHaveBeenCalled();
    });

    test("the lookup knows an address by the range it is in", async () => {
      const active: Array<ActiveIndicator> =
        await ThreatIntelIndicatorService.findActiveIndicatorsByValues({
          projectId,
          values: [
            "198.51.100.200",
            "198.51.101.1",
            "2001:db8:abcd:42::1",
            "10.20.1.1",
          ],
          now: OneUptimeDate.getCurrentDate(),
        });

      expect(
        active
          .map((indicator: ActiveIndicator): string => {
            const matched: unknown = (
              indicator as unknown as Record<string, unknown>
            )["matchedValue"];

            return `${String(matched)} in ${indicator.indicatorValue}`;
          })
          .sort(),
      ).toEqual(
        [
          `198.51.100.200 in ${LIST_RANGE_V4}`,
          `2001:db8:abcd:42::1 in ${LIST_RANGE_V6}`,
          `10.20.1.1 in ${WIDE_RANGE}`,
          `10.20.1.1 in ${NARROW_RANGE}`,
        ].sort(),
      );
    });

    /*
     * As many values as the enricher asks at once: as one parameter they
     * were more than ClickHouse takes ("Field value too long"), and the
     * whole batch went untagged.
     */
    test("a lookup of 5,000 values, as the enricher asks them, is answered", async () => {
      const values: Array<string> = [];

      for (let index: number = 0; values.length < 4998; index++) {
        values.push(`host-${index}.corp.example.com`);
      }

      values.push("198.51.100.200", LIST_ADDRESS);

      const active: Array<ActiveIndicator> =
        await ThreatIntelIndicatorService.findActiveIndicatorsByValues({
          projectId,
          values,
          now: OneUptimeDate.getCurrentDate(),
        });

      expect(
        active
          .map((indicator: ActiveIndicator): string => {
            return `${String(indicator.matchedValue ?? indicator.indicatorValue)} in ${indicator.indicatorValue}`;
          })
          .sort(),
      ).toEqual(
        [
          `198.51.100.200 in ${LIST_RANGE_V4}`,
          `${LIST_ADDRESS} in ${LIST_ADDRESS}`,
        ].sort(),
      );
    });

    test("an event arriving inside a range is tagged with it, the narrower of two", async () => {
      const events: Array<NormalizedSecurityEvent> = [
        { observables: ["web-01", "198.51.100.200"], attributes: {} },
        { observables: ["10.20.1.1"], attributes: {} },
        { observables: ["198.51.101.1"], attributes: {} },
      ] as unknown as Array<NormalizedSecurityEvent>;

      await ThreatIntelEnricher.enrichNormalizedEvents({ projectId, events });

      expect(events[0]!.attributes[ENRICHMENT_MATCHED_ATTRIBUTE]).toBe("true");
      expect(events[0]!.attributes[ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE]).toBe(
        LIST_RANGE_V4,
      );
      // As confident as the /8, and narrower: the /16 is what it matched.
      expect(events[1]!.attributes[ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE]).toBe(
        NARROW_RANGE,
      );
      expect(
        events[2]!.attributes[ENRICHMENT_MATCHED_ATTRIBUTE],
      ).toBeUndefined();
      expect(logger.error).not.toHaveBeenCalled();
    });

    test("a TAXII collection's ranges match the addresses inside them, either way STIX writes one", async () => {
      const result: FeedPollResult = await ThreatIntelFeedPoller.pollFeed(
        feedOf({
          projectId,
          feedId: taxiiFeedId,
          feedType: ThreatIntelFeedType.Taxii,
          name: "Partner MISP",
        }),
        taxiiServing([
          stixIndicator({
            id: TAXII_IDS.subset,
            pattern: `[ipv4-addr:value ISSUBSET '${TAXII_RANGE_V4}']`,
            confidence: 85,
          }),
          stixIndicator({
            id: TAXII_IDS.equality,
            pattern: `[ipv6-addr:value = '2001:DB8:BEEF:0::/48']`,
            confidence: 60,
          }),
        ]),
      );

      expect(result.unsupportedPatterns).toBe(0);
      expect(result.indicatorRowsIngested).toBe(2);

      const matches: Array<IndicatorMatchGroup> =
        await ThreatIntelIndicatorService.findIndicatorMatches({
          projectId,
          feedId: taxiiFeedId,
          startTime: new Date(now.getTime() - 30 * MINUTE),
          endTime: OneUptimeDate.getCurrentDate(),
          maxGroups: 100,
        });

      expect(matches.map(describeMatch).sort()).toEqual(
        [
          `${TAXII_RANGE_V4} (ipv4-addr, 85) in 1 event`,
          `${TAXII_RANGE_V6} (ipv6-addr, 60) in 1 event`,
        ].sort(),
      );
    });

    test("the events a range's match keeps are the ones with an address inside it", async () => {
      const matches: Array<IndicatorMatchGroup> =
        await ThreatIntelIndicatorService.findIndicatorMatches({
          projectId,
          feedId: listFeedId,
          startTime: new Date(now.getTime() - 30 * MINUTE),
          endTime: now,
          maxGroups: 100,
        });

      const range: IndicatorMatchGroup = matches.find(
        (match: IndicatorMatchGroup): boolean => {
          return match.indicatorValue === LIST_RANGE_V4;
        },
      )!;

      // The addresses the events named, as they wrote them.
      expect([...(range.rangeAddresses || [])].sort()).toEqual(
        [
          "198.51.100.0",
          "198.51.100.255",
          "198.51.100.10",
          "198.51.100.11",
          "::ffff:198.51.100.9",
        ].sort(),
      );

      const kept: Map<string, SecurityDetectionMatchedEvents> =
        await ThreatIntelMatcher.readMatchedEvents({
          projectId,
          matchedGroups: matches,
          startTime: new Date(now.getTime() - 30 * MINUTE),
          endTime: now,
        });

      expect(logger.warn).not.toHaveBeenCalled();
      expect(
        kept
          .get(LIST_RANGE_V4)!
          .events.map((event: SecurityDetectionMatchedEvent): string => {
            return event.message;
          })
          .sort(),
      ).toEqual(
        [
          "the range's first address",
          "the range's last address",
          "two addresses inside",
          "mapped into IPv6",
        ].sort(),
      );
      expect(
        kept
          .get(LIST_RANGE_V6)!
          .events.map((event: SecurityDetectionMatchedEvent): string => {
            return event.message;
          })
          .sort(),
      ).toEqual(
        [
          "the IPv6 range's first address",
          "the IPv6 range's last address",
          "the IPv6 range in capitals",
        ].sort(),
      );
      // A value's own events are kept as they always were.
      expect(
        kept
          .get(LIST_ADDRESS)!
          .events.map((event: SecurityDetectionMatchedEvent): string => {
            return event.message;
          }),
      ).toEqual(["the list's address"]);
    });

    test("a case's What matched reads a range's events by the addresses inside it", async () => {
      const count: (groupValue: string) => Promise<Array<string>> = async (
        groupValue: string,
      ): Promise<Array<string>> => {
        const statement: Statement = SQL`SELECT message FROM ${new SecurityEvent().tableName} WHERE projectId = ${{
          type: TableColumnType.ObjectID,
          value: projectId,
        }} AND `;
        statement.append(indicatorCondition(groupValue));
        statement.append(" ORDER BY message");

        const rows: Array<{ message: string }> = (await (
          await connection.client.query({
            query: statement.query,
            query_params: statement.query_params,
            format: "JSONEachRow",
          })
        ).json()) as Array<{ message: string }>;

        return rows.map((row: { message: string }): string => {
          return row.message;
        });
      };

      expect(await count(LIST_RANGE_V4)).toEqual(
        [
          "mapped into IPv6",
          "the range's first address",
          "the range's last address",
          "two addresses inside",
        ].sort(),
      );
      expect(await count(TAXII_RANGE_V6)).toEqual([
        "inside the TAXII IPv6 range",
      ]);
      // A value that is no range is read by its value, as it always was.
      expect(await count(LIST_ADDRESS)).toEqual(["the list's address"]);
    });

    test("a matcher check of a range names the addresses inside it: its finding, its case and their risk", async () => {
      const feed: ThreatIntelFeed = listFeed();
      feed.shouldCreateAlert = false;
      feed.shouldCreateIncident = false;
      feed.shouldCreateCase = true;
      feed.shouldWriteDetectionFinding = true;
      feed.lastEvaluatedAt = new Date(now.getTime() - 30 * MINUTE);

      const signals: Array<SecurityDetectionSignal> = [];
      jest.spyOn(SecurityCaseIngest, "recordDetections").mockImplementation(((
        recorded: Array<SecurityDetectionSignal>,
      ) => {
        signals.push(...recorded);
        return Promise.resolve({
          casesOpened: recorded.length,
          detectionsAdded: recorded.length,
          detectionsRepeated: 0,
        });
      }) as never);

      const risks: Array<SecurityRiskFinding> = [];
      jest.spyOn(SecurityEntityRiskRecorder, "record").mockImplementation(((
        findings: Array<SecurityRiskFinding>,
      ) => {
        risks.push(...findings);
        return Promise.resolve({ entitiesUpdated: 0, riskCasesRaised: 0 });
      }) as never);

      const checked: ThreatIntelMatchResult =
        await ThreatIntelMatcher.evaluateFeed(feed);

      expect(checked.matchedIndicators).toBe(5);

      const signal: SecurityDetectionSignal = signals.find(
        (candidate: SecurityDetectionSignal): boolean => {
          return candidate.groupValue === LIST_RANGE_V4;
        },
      )!;

      // The case is about the addresses, never about the range's text.
      const values: Array<string> = signal.entities.map(
        (entity: SecurityEntity): string => {
          return entity.value;
        },
      );

      expect(values).not.toContain(LIST_RANGE_V4);
      expect(values).toEqual(
        expect.arrayContaining([
          "198.51.100.0",
          "198.51.100.255",
          "198.51.100.10",
          "198.51.100.11",
          "::ffff:198.51.100.9",
        ]),
      );
      expect(
        signal.entities
          .filter((entity: SecurityEntity): boolean => {
            return entity.value.startsWith("198.51.100.");
          })
          .every((entity: SecurityEntity): boolean => {
            return entity.type === SecurityEntityType.IpAddress;
          }),
      ).toBe(true);
      expect(signal.description).toContain("Addresses inside the range:");
      expect(signal.matchedEvents?.events).toHaveLength(4);

      // Each address inside the range adds to its own risk.
      const rangeRisk: SecurityRiskFinding | undefined = risks.find(
        (finding: SecurityRiskFinding): boolean => {
          return finding.entities.some((entity: SecurityEntity): boolean => {
            return entity.value === "198.51.100.255";
          });
        },
      );

      expect(rangeRisk).toBeDefined();
      expect(
        rangeRisk!.entities.every((entity: SecurityEntity): boolean => {
          return entity.type === SecurityEntityType.IpAddress;
        }),
      ).toBe(true);

      const [finding] = await readJson<{ message: string }>(
        connection.client,
        `SELECT message FROM ${database}.${new SecurityEvent().tableName} WHERE projectId = '${projectId.toString()}' AND classUid = 2004 AND attributes['oneuptime.threat.indicator_value'] = '${LIST_RANGE_V4}'`,
      );

      expect(finding!.message).toContain(`${LIST_RANGE_V4} (4 events from `);
      expect(finding!.message).toContain("198.51.100.255");
    });

    test("a range the list drops stops matching at once", async () => {
      const later: Date = new Date(now.getTime() + 1000);
      const result: ListFeedPollResult = await ThreatIntelListSource.poll(
        listFeed(),
        {
          fetchImplementation: serving(
            [LIST_RANGE_V4, LIST_RANGE_V6, LIST_ADDRESS, WIDE_RANGE].join("\n"),
          ),
          now: later,
        },
      );

      expect(result.letGo).toBe(1);

      const matches: Array<IndicatorMatchGroup> =
        await ThreatIntelIndicatorService.findIndicatorMatches({
          projectId,
          feedId: listFeedId,
          startTime: new Date(now.getTime() - 30 * MINUTE),
          endTime: new Date(later.getTime() + 1000),
          maxGroups: 100,
        });

      expect(
        matches.map((match: IndicatorMatchGroup): string => {
          return match.indicatorValue;
        }),
      ).not.toContain(NARROW_RANGE);
      expect(
        matches.map((match: IndicatorMatchGroup): string => {
          return match.indicatorValue;
        }),
      ).toContain(WIDE_RANGE);
    });
  });
});

/*
 * A CHECK READS WHAT ITS WINDOW NAMES FIRST (#12239).
 *
 * A matcher's check of a feed joined the window's events against every
 * active indicator of the feed, resolved before the window was read: for
 * every feed, every minute, a window with no events included. A check now
 * reads the window's distinct observables first, looks them - and the
 * ranges of the feed's lengths their addresses are in - up by the table's
 * sort key, and joins the window against what it found alone; a window
 * that names too much is joined against the whole feed, as before
 * (findIndicatorMatchesAcrossFeed).
 *
 * One feed holds every kind of indicator a check meets: values and ranges
 * of both families, a revoked value and a revoked range, an expired value
 * and an expired range, one not valid yet, a value one identity revoked
 * and another still claims, another feed's value. Its window's events name
 * them in every spelling the joins read: mixed case, an IPv4-mapped IPv6
 * address, an uncompressed IPv6 address, a range's own text. The two ways
 * of checking must find the same matches, under both analyzers.
 */
integration(
  "a check reads what its window names first, against ClickHouse (#12239)",
  () => {
    const windowDatabase: string = `${database}_window`;
    let clickhouse: ClickhouseDatabase;
    let client: ClickhouseClient;
    const connections: Array<Connection> = [];
    const originals: Array<ConnectableService> = [];
    const projectId: ObjectID = ObjectID.generate();
    const otherProjectId: ObjectID = ObjectID.generate();
    const feedId: ObjectID = ObjectID.generate();
    const otherFeedId: ObjectID = ObjectID.generate();
    const waitForAsyncInsert: string | undefined =
      process.env["TELEMETRY_WAIT_FOR_ASYNC_INSERT"];
    let now: Date;

    // What a check of the window finds, whichever way it checks.
    const EXPECTED: Array<string> = [
      // "Evil.Example" and "evil.example".
      "evil.example (domain-name, 80) in 2 events",
      // "::ffff:203.0.113.7" and "203.0.113.7".
      "203.0.113.7 (ipv4-addr, 70) in 2 events",
      // "2001:DB8:0:0:0:0:0:7".
      "2001:db8::7 (ipv6-addr, 60) in 1 event",
      // Its first and last address, a mapped one inside it, and its own text.
      "198.51.100.0/24 (ipv4-addr, 90) in 4 events",
      // An address in both, and one in the wider alone.
      "10.20.30.0/24 (ipv4-addr, 55) in 1 event",
      "10.20.0.0/16 (ipv4-addr, 50) in 2 events",
      // "2001:DB8:ABCD:1::1".
      "2001:db8:abcd::/48 (ipv6-addr, 65) in 1 event",
      // The identity that still claims it, at its own confidence.
      "shared.example (domain-name, 40) in 1 event",
    ];

    // The window's values, as the joins read them, and those that are addresses.
    const WINDOW_ADDRESSES: Array<string> = [
      "203.0.113.7",
      "2001:db8::7",
      "198.51.100.0",
      "198.51.100.255",
      "198.51.100.9",
      "198.51.101.0",
      "198.51.99.255",
      "10.20.30.40",
      "10.20.99.1",
      "2001:db8:abcd:1::1",
      "192.0.2.5",
      "100.64.1.1",
    ];

    const WINDOW_VALUES: Array<string> = [
      ...WINDOW_ADDRESSES,
      "evil.example",
      "web-01",
      "revoked.example",
      "expired.example",
      "future.example",
      "shared.example",
      "other-feed.example",
      "198.51.100.0/24",
    ];

    function windowOf(): FindIndicatorMatchesData {
      return {
        projectId,
        feedId,
        startTime: new Date(now.getTime() - 30 * MINUTE),
        endTime: now,
        maxGroups: 100,
      };
    }

    beforeAll(async (): Promise<void> => {
      const url: URL = new URL(endpoint!);
      const options: ClickHouseClientConfigOptions = {
        url: `${url.protocol}//${url.host}`,
        username: decodeURIComponent(url.username) || "default",
        password: decodeURIComponent(url.password),
        database: windowDatabase,
        request_timeout: 120000,
      };

      clickhouse = new ClickhouseDatabase(options);
      client = await clickhouse.connect(options);

      await createTable(
        client,
        clickhouse,
        ThreatIntelIndicator,
        windowDatabase,
      );
      await createTable(client, clickhouse, SecurityEvent, windowDatabase);

      connections.push({
        name: "the current analyzer",
        database: clickhouse,
        client,
      });

      const [setting] = await readJson<{ name: string }>(
        client,
        "SELECT name FROM system.settings WHERE name IN ('enable_analyzer', 'allow_experimental_analyzer') ORDER BY name = 'enable_analyzer' DESC LIMIT 1",
      );

      if (setting) {
        const olderOptions: ClickHouseClientConfigOptions = {
          ...options,
          clickhouse_settings: { [setting.name]: 0 } as ClickHouseSettings,
        };
        const olderDatabase: ClickhouseDatabase = new ClickhouseDatabase(
          olderOptions,
        );

        connections.push({
          name: "the older analyzer",
          database: olderDatabase,
          client: await olderDatabase.connect(olderOptions),
        });
      }

      for (const service of services) {
        originals.push({ ...service });
      }

      process.env["TELEMETRY_WAIT_FOR_ASYNC_INSERT"] = "true";

      // Redis: the generations of the range lengths the checks remember. None stored yet.
      jest.spyOn(GlobalCache, "getString").mockResolvedValue(null as never);
      jest
        .spyOn(GlobalCache, "setString")
        .mockResolvedValue(undefined as never);

      now = OneUptimeDate.getCurrentDate();

      const past: string = "2026-01-02 00:00:00.000000000";
      const tomorrow: string = OneUptimeDate.toClickhouseDateTime64(
        OneUptimeDate.addRemoveDays(now, 1),
      );

      // Written through the service, as a poll writes them.
      useConnection(connections[0]!);

      await ThreatIntelIndicatorService.insertJsonRows(
        [
          { type: "domain-name", value: "evil.example", confidence: 80 },
          { type: "ipv4-addr", value: "203.0.113.7", confidence: 70 },
          { type: "ipv6-addr", value: "2001:db8::7", confidence: 60 },
          { type: "ipv4-addr", value: "198.51.100.0/24", confidence: 90 },
          { type: "ipv4-addr", value: "10.20.0.0/16", confidence: 50 },
          { type: "ipv4-addr", value: "10.20.30.0/24", confidence: 55 },
          { type: "ipv6-addr", value: "2001:db8:abcd::/48", confidence: 65 },
          // Revoked by a later version of the same identity: a value and a range.
          { type: "domain-name", value: "revoked.example", confidence: 80 },
          {
            type: "domain-name",
            value: "revoked.example",
            confidence: 80,
            revoked: true,
            version: 2,
          },
          { type: "ipv4-addr", value: "192.0.2.0/24", confidence: 80 },
          {
            type: "ipv4-addr",
            value: "192.0.2.0/24",
            confidence: 80,
            revoked: true,
            version: 2,
          },
          // Expired: a value and a range. And one not valid until tomorrow.
          {
            type: "domain-name",
            value: "expired.example",
            confidence: 80,
            validUntil: past,
          },
          {
            type: "ipv4-addr",
            value: "100.64.0.0/16",
            confidence: 80,
            validUntil: past,
          },
          {
            type: "domain-name",
            value: "future.example",
            confidence: 80,
            validFrom: tomorrow,
          },
          // One identity revoked it, another still claims it.
          {
            type: "domain-name",
            value: "shared.example",
            confidence: 95,
            stixId: "indicator--a",
            revoked: true,
          },
          {
            type: "domain-name",
            value: "shared.example",
            confidence: 40,
            stixId: "indicator--b",
          },
        ].map(
          (indicator: {
            type: string;
            value: string;
            confidence: number;
            stixId?: string;
            revoked?: boolean;
            version?: number;
            validFrom?: string;
            validUntil?: string;
          }): JSONObject => {
            return indicatorRow({ projectId, feedId, ...indicator });
          },
        ),
      );

      // Another feed's value: never this feed's match.
      await ThreatIntelIndicatorService.insertJsonRows([
        indicatorRow({
          projectId,
          feedId: otherFeedId,
          type: "domain-name",
          value: "other-feed.example",
          confidence: 80,
        }),
      ]);

      const inWindow: Date = new Date(now.getTime() - 5 * MINUTE);
      const event: (
        observables: Array<string>,
        message: string,
      ) => JSONObject = (
        observables: Array<string>,
        message: string,
      ): JSONObject => {
        return eventRow({ projectId, time: inWindow, observables, message });
      };

      await client.insert({
        table: `${windowDatabase}.${new SecurityEvent().tableName}`,
        format: "JSONEachRow",
        values: [
          event(["Evil.Example", "web-01"], "mixed case"),
          event(["evil.example"], "as stored"),
          event(["::ffff:203.0.113.7"], "a mapped address"),
          event(["203.0.113.7", "2001:DB8:0:0:0:0:0:7"], "two addresses"),
          event(["198.51.100.0"], "the range's first address"),
          event(["198.51.100.255"], "the range's last address"),
          event(["::ffff:198.51.100.9"], "a mapped address in the range"),
          event(["198.51.101.0"], "just above the range"),
          event(["198.51.99.255"], "just below the range"),
          event(["10.20.30.40"], "in both ranges"),
          event(["10.20.99.1"], "in the wider range"),
          event(["2001:DB8:ABCD:1::1"], "in the IPv6 range"),
          event(
            [
              "revoked.example",
              "192.0.2.5",
              "expired.example",
              "100.64.1.1",
              "future.example",
            ],
            "nothing in force",
          ),
          event(["shared.example"], "a value another identity still claims"),
          event(["other-feed.example"], "another feed's value"),
          event(["198.51.100.0/24"], "the range's own text"),
          // A finding, another project's event, and one before the window: none of them read.
          {
            ...event(["evil.example"], "a finding"),
            classUid: DETECTION_FINDING_CLASS_UID,
          },
          eventRow({
            projectId: otherProjectId,
            time: inWindow,
            observables: ["evil.example"],
            message: "another project",
          }),
          eventRow({
            projectId,
            time: new Date(now.getTime() - 120 * MINUTE),
            observables: ["evil.example"],
            message: "before the window",
          }),
        ],
        clickhouse_settings: { wait_for_async_insert: 1 },
      });
    });

    afterAll(async (): Promise<void> => {
      jest.restoreAllMocks();

      services.forEach((service: ConnectableService, index: number): void => {
        if (originals[index]) {
          service.database = originals[index]!.database;
          service.databaseClient = originals[index]!.databaseClient;
          service.ingestDatabase = originals[index]!.ingestDatabase;
          service.ingestDatabaseClient = originals[index]!.ingestDatabaseClient;
        }
      });

      if (waitForAsyncInsert === undefined) {
        delete process.env["TELEMETRY_WAIT_FOR_ASYNC_INSERT"];
      } else {
        process.env["TELEMETRY_WAIT_FOR_ASYNC_INSERT"] = waitForAsyncInsert;
      }

      if (client) {
        await client.command({
          query: `DROP DATABASE IF EXISTS ${windowDatabase}`,
        });
      }

      for (const connection of connections) {
        await connection.database.disconnect();
      }
    });

    test("the server knows the older analyzer, so both are run", () => {
      expect(
        connections.map((connection: Connection): string => {
          return connection.name;
        }),
      ).toEqual(["the current analyzer", "the older analyzer"]);
    });

    describe.each([
      ["the current analyzer", 0],
      ["the older analyzer", 1],
    ])("through %s", (_name: string, position: number) => {
      beforeAll(() => {
        useConnection(connections[position]!);
        ThreatIntelIndicatorService.clearRangePrefixLengthsCache();
      });

      test("a check finds what a check across the feed finds: values and ranges, in force or not, in every spelling", async () => {
        const fromWindow: CheckReading<Array<IndicatorMatchGroup>> =
          await readingOf(client, () => {
            return ThreatIntelIndicatorService.findIndicatorMatches(windowOf());
          });
        const acrossFeed: Array<IndicatorMatchGroup> =
          await ThreatIntelIndicatorService.findIndicatorMatchesAcrossFeed(
            windowOf(),
          );

        expect(fromWindow.result.map(describeMatch).sort()).toEqual(
          [...EXPECTED].sort(),
        );
        expect(acrossFeed.map(describeMatch).sort()).toEqual(
          [...EXPECTED].sort(),
        );

        // Each range's match names the same addresses, as the events wrote them.
        expect(describeRangeAddresses(fromWindow.result)).toEqual(
          describeRangeAddresses(acrossFeed),
        );
        expect(describeRangeAddresses(fromWindow.result)).toEqual(
          [
            "10.20.0.0/16: 10.20.30.40, 10.20.99.1",
            "10.20.30.0/24: 10.20.30.40",
            "198.51.100.0/24: 198.51.100.0, 198.51.100.255, ::ffff:198.51.100.9",
            "2001:db8:abcd::/48: 2001:DB8:ABCD:1::1",
          ].sort(),
        );

        // The window, the feed's lengths, one lookup, and a join of what it found of each kind.
        expect(fromWindow.statements).toHaveLength(5);
      });

      test("a check of a window with no events reads nothing of the feed", async () => {
        const reading: CheckReading<Array<IndicatorMatchGroup>> =
          await readingOf(client, () => {
            return ThreatIntelIndicatorService.findIndicatorMatches({
              ...windowOf(),
              startTime: new Date(now.getTime() + MINUTE),
              endTime: new Date(now.getTime() + 2 * MINUTE),
            });
          });

        expect(reading.result).toEqual([]);
        expect(reading.statements).toHaveLength(1);
        expect(reading.statements.filter(readsIndicators)).toEqual([]);
        // Not a row of the feed's: the window holds no event.
        expect(reading.rows).toBe(0);
      });

      test("the window's values are read as the joins read them, and a window over a bound says so", async () => {
        const window: WindowObservables =
          await ThreatIntelIndicatorService.findWindowObservables({
            projectId,
            startTime: windowOf().startTime,
            endTime: now,
            maxValues: 1000,
            maxBytes: 1024 * 1024,
          });

        expect(window.isOverBound).toBe(false);
        expect([...window.values].sort()).toEqual([...WINDOW_VALUES].sort());
        expect([...window.addresses].sort()).toEqual(
          [...WINDOW_ADDRESSES].sort(),
        );

        // One value more than asked for: over the bound.
        const fewer: WindowObservables =
          await ThreatIntelIndicatorService.findWindowObservables({
            projectId,
            startTime: windowOf().startTime,
            endTime: now,
            maxValues: WINDOW_VALUES.length - 1,
            maxBytes: 1024 * 1024,
          });

        expect(fewer.isOverBound).toBe(true);

        // As many as there are: within it.
        const exactly: WindowObservables =
          await ThreatIntelIndicatorService.findWindowObservables({
            projectId,
            startTime: windowOf().startTime,
            endTime: now,
            maxValues: WINDOW_VALUES.length,
            maxBytes: 1024 * 1024,
          });

        expect(exactly.isOverBound).toBe(false);
        expect(exactly.values).toHaveLength(WINDOW_VALUES.length);

        // More bytes than asked for: the values from the one that crosses the bound on are left out.
        const fewerBytes: WindowObservables =
          await ThreatIntelIndicatorService.findWindowObservables({
            projectId,
            startTime: windowOf().startTime,
            endTime: now,
            maxValues: 1000,
            maxBytes: 40,
          });

        expect(fewerBytes.isOverBound).toBe(true);
        expect(fewerBytes.values.length).toBeLessThan(WINDOW_VALUES.length);
        expect(fewerBytes.values.length).toBeGreaterThan(0);
      });

      test("a range of a length the feed never had is matched from the check after it is written", async () => {
        // A project and a feed of their own: the fixture's stay as they are.
        const rangeProjectId: ObjectID = ObjectID.generate();
        const rangeFeedId: ObjectID = ObjectID.generate();
        const check: FindIndicatorMatchesData = {
          projectId: rangeProjectId,
          feedId: rangeFeedId,
          startTime: windowOf().startTime,
          endTime: now,
          maxGroups: 100,
        };

        await ThreatIntelIndicatorService.insertJsonRows([
          indicatorRow({
            projectId: rangeProjectId,
            feedId: rangeFeedId,
            type: "ipv4-addr",
            value: "203.0.113.0/24",
            confidence: 80,
          }),
        ]);

        await client.insert({
          table: `${windowDatabase}.${new SecurityEvent().tableName}`,
          format: "JSONEachRow",
          values: [
            eventRow({
              projectId: rangeProjectId,
              time: new Date(now.getTime() - 5 * MINUTE),
              observables: ["172.20.1.1"],
              message: "in a /12 the feed does not hold yet",
            }),
          ],
          clickhouse_settings: { wait_for_async_insert: 1 },
        });

        // The feed's lengths are /24 alone, and remembered so.
        expect(
          await ThreatIntelIndicatorService.findIndicatorMatches(check),
        ).toEqual([]);

        await ThreatIntelIndicatorService.insertJsonRows([
          indicatorRow({
            projectId: rangeProjectId,
            feedId: rangeFeedId,
            type: "ipv4-addr",
            value: "172.16.0.0/12",
            confidence: 75,
          }),
        ]);

        expect(
          (await ThreatIntelIndicatorService.findIndicatorMatches(check)).map(
            describeMatch,
          ),
        ).toEqual(["172.16.0.0/12 (ipv4-addr, 75) in 1 event"]);
      });

      /*
       * The enricher's lookup of a batch's addresses keeps the project's
       * lengths under the generation a write of a range starts (#12504):
       * read once, remembered batch after batch, and read again for the
       * batch after a range is written.
       */
      test("a batch's address inside a range of a length the project never had is found from the batch after the range is written, the project's lengths read once each write", async () => {
        // A project and a feed of their own: the fixture's stay as they are.
        const rangeProjectId: ObjectID = ObjectID.generate();
        const rangeFeedId: ObjectID = ObjectID.generate();

        const lookUp: () => Promise<
          CheckReading<Array<ActiveIndicator>>
        > = async (): Promise<CheckReading<Array<ActiveIndicator>>> => {
          return await readingOf(client, () => {
            return ThreatIntelIndicatorService.findActiveIndicatorsByValues({
              projectId: rangeProjectId,
              values: ["172.20.1.1"],
              now: OneUptimeDate.getCurrentDate(),
            });
          });
        };

        const lengthsReads: (reading: CheckReading<unknown>) => number = (
          reading: CheckReading<unknown>,
        ): number => {
          return reading.statements.filter((statement: string): boolean => {
            return statement.includes(
              "SELECT DISTINCT indicatorType AS rangeType",
            );
          }).length;
        };

        const found: (
          reading: CheckReading<Array<ActiveIndicator>>,
        ) => Array<string> = (
          reading: CheckReading<Array<ActiveIndicator>>,
        ): Array<string> => {
          return reading.result.map((indicator: ActiveIndicator): string => {
            return `${String(indicator.matchedValue ?? indicator.indicatorValue)} in ${indicator.indicatorValue}`;
          });
        };

        await ThreatIntelIndicatorService.insertJsonRows([
          indicatorRow({
            projectId: rangeProjectId,
            feedId: rangeFeedId,
            type: "ipv4-addr",
            value: "203.0.113.0/24",
            confidence: 80,
          }),
        ]);

        // The project's lengths are /24 alone: read by the first batch, and remembered.
        const first: CheckReading<Array<ActiveIndicator>> = await lookUp();
        const second: CheckReading<Array<ActiveIndicator>> = await lookUp();

        expect(found(first)).toEqual([]);
        expect(found(second)).toEqual([]);
        expect(lengthsReads(first)).toBe(1);
        expect(lengthsReads(second)).toBe(0);

        await ThreatIntelIndicatorService.insertJsonRows([
          indicatorRow({
            projectId: rangeProjectId,
            feedId: rangeFeedId,
            type: "ipv4-addr",
            value: "172.16.0.0/12",
            confidence: 75,
          }),
        ]);

        const third: CheckReading<Array<ActiveIndicator>> = await lookUp();
        const fourth: CheckReading<Array<ActiveIndicator>> = await lookUp();

        expect(found(third)).toEqual(["172.20.1.1 in 172.16.0.0/12"]);
        expect(found(fourth)).toEqual(["172.20.1.1 in 172.16.0.0/12"]);
        expect(lengthsReads(third)).toBe(1);
        expect(lengthsReads(fourth)).toBe(0);
      });
    });
  },
);

/*
 * HOW FAST A MILLION RANGES ARE MATCHED (#11518).
 *
 * One feed of a million ranges, of five lengths and both families - the
 * size of the largest lists a project subscribes to, many times over - and
 * 200,000 events of four observables each in the window, two of them
 * random IPv4 addresses (more than half of them inside one of the ranges)
 * and one an IPv6 address. The rows are made by the database itself, from
 * numbers, so the suite holds no generator of its own. A check's join and
 * a batch's lookup of 1,000 addresses are timed under both analyzers, and
 * each must still find the planted ranges' addresses at their edges.
 *
 * The bounds are generous - the reads' own time limits - so a busy runner
 * does not fail them: what they guard is the shape of the work, a hash
 * table looked up once a length, against a scan of every range for every
 * address that takes minutes at this size. The times are written to the
 * run's log.
 */
integration("a million threat intel ranges against ClickHouse (#11518)", () => {
  const RANGE_COUNT: number = 1000000;
  const EVENT_COUNT: number = 200000;

  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  const connections: Array<Connection> = [];
  const originals: Array<ConnectableService> = [];
  const projectId: ObjectID = ObjectID.generate();
  const feedId: ObjectID = ObjectID.generate();
  const millionDatabase: string = `${database}_million`;
  let now: Date;
  const timings: Array<string> = [];

  beforeAll(async (): Promise<void> => {
    const url: URL = new URL(endpoint!);
    const options: ClickHouseClientConfigOptions = {
      url: `${url.protocol}//${url.host}`,
      username: decodeURIComponent(url.username) || "default",
      password: decodeURIComponent(url.password),
      database: millionDatabase,
      request_timeout: 300000,
    };

    clickhouse = new ClickhouseDatabase(options);
    client = await clickhouse.connect(options);

    await createTable(
      client,
      clickhouse,
      ThreatIntelIndicator,
      millionDatabase,
    );
    await createTable(client, clickhouse, SecurityEvent, millionDatabase);

    connections.push({
      name: "the current analyzer",
      database: clickhouse,
      client,
    });

    const [setting] = await readJson<{ name: string }>(
      client,
      "SELECT name FROM system.settings WHERE name IN ('enable_analyzer', 'allow_experimental_analyzer') ORDER BY name = 'enable_analyzer' DESC LIMIT 1",
    );

    if (setting) {
      const olderOptions: ClickHouseClientConfigOptions = {
        ...options,
        clickhouse_settings: { [setting.name]: 0 } as ClickHouseSettings,
      };
      const olderDatabase: ClickhouseDatabase = new ClickhouseDatabase(
        olderOptions,
      );

      connections.push({
        name: "the older analyzer",
        database: olderDatabase,
        client: await olderDatabase.connect(olderOptions),
      });
    }

    for (const service of services) {
      originals.push({ ...service });
    }

    now = OneUptimeDate.getCurrentDate();

    const indicators: string = `${millionDatabase}.${new ThreatIntelIndicator().tableName}`;
    const project: string = projectId.toString();
    const feed: string = feedId.toString();

    // Each block of ranges: how many, their type, and their text from the row's number.
    const blocks: Array<[number, string, string]> = [
      // 700,000 /24s from 1.0.0.0, 100,000 /20s from 20.0.0.0, 30,000 /16s from 45.0.0.0.
      [
        700000,
        "ipv4-addr",
        "concat(IPv4NumToString(toUInt32(16777216 + number * 256)), '/24')",
      ],
      [
        100000,
        "ipv4-addr",
        "concat(IPv4NumToString(toUInt32(335544320 + number * 4096)), '/20')",
      ],
      [
        30000,
        "ipv4-addr",
        "concat(IPv4NumToString(toUInt32(754974720 + number * 65536)), '/16')",
      ],
      /*
       * 120,000 /64s under 2600::/16 and 49,998 /48s under 2a00::/16, each
       * written the one way a feed's ranges are kept (RFC 5952: no leading
       * zeros, the zeros at the end as "::"), as the lookups find them.
       */
      [
        120000,
        "ipv6-addr",
        "concat('2600:', toString(intDiv(number, 60000)), ':', replaceRegexpOne(lower(hex(toUInt16(1 + number % 60000))), '^0+', ''), '::/64')",
      ],
      [
        49998,
        "ipv6-addr",
        "concat('2a00:0:', replaceRegexpOne(lower(hex(toUInt16(1 + number))), '^0+', ''), '::/48')",
      ],
    ];

    for (const [count, type, value] of blocks) {
      await client.command({
        query: `INSERT INTO ${indicators} (_id, createdAt, projectId, feedId, feedName, stixId, indicatorType, indicatorValue, indicatorName, confidence, stixLabels, validFrom, validUntil, revoked, version, retentionDate) SELECT toString(generateUUIDv4()), now(), '${project}', '${feed}', 'A million ranges', 'list', '${type}', ${value}, '', 50, [], toDateTime64('2026-01-01 00:00:00', 9), toDateTime64('2099-01-01 00:00:00', 9), false, 1, toDate('2099-01-02') FROM numbers(${count})`,
      });
    }

    // The two planted ranges, written as a list's poll writes them: the million's last two.
    await client.insert({
      table: indicators,
      format: "JSONEachRow",
      values: [LIST_RANGE_V4, LIST_RANGE_V6].map(
        (value: string): JSONObject => {
          return {
            _id: ObjectID.generate().toString(),
            createdAt: OneUptimeDate.toClickhouseDateTime(now),
            projectId: project,
            feedId: feed,
            feedName: "A million ranges",
            stixId: "list",
            indicatorType: value.includes(":") ? "ipv6-addr" : "ipv4-addr",
            indicatorValue: value,
            indicatorName: "",
            confidence: 90,
            stixLabels: [],
            validFrom: "2026-01-01 00:00:00.000000000",
            validUntil: "2099-01-01 00:00:00.000000000",
            revoked: false,
            version: 1,
            retentionDate: "2099-01-02 00:00:00",
          };
        },
      ),
      clickhouse_settings: { wait_for_async_insert: 1 },
    });

    const [stored] = await readJson<{ ranges: string }>(
      client,
      `SELECT count() AS ranges FROM ${indicators} WHERE projectId = '${project}'`,
    );

    expect(Number(stored!.ranges)).toBe(RANGE_COUNT);

    // 200,000 events: two IPv4 addresses below 198.0.0.0, one IPv6 address under 2600::/16, one user.
    const inWindow: string = OneUptimeDate.toClickhouseDateTime64(
      new Date(now.getTime() - 10 * MINUTE),
    );

    await client.command({
      query: `INSERT INTO ${millionDatabase}.${new SecurityEvent().tableName} (_id, projectId, primaryEntityId, primaryEntityType, time, createdAt, eventUid, classUid, className, message, observables, retentionDate) SELECT toString(generateUUIDv4()), '${project}', toString(generateUUIDv4()), '${ServiceType.OpenTelemetry}', toDateTime64('${inWindow}', 9), now(), toString(generateUUIDv4()), 4001, 'Network Activity', 'bulk traffic', [IPv4NumToString(toUInt32(cityHash64(number, 1) % 3321888768)), IPv4NumToString(toUInt32(cityHash64(number, 2) % 3321888768)), concat('2600:', toString(cityHash64(number, 3) % 2), ':', lower(hex(toUInt16(1 + cityHash64(number, 4) % 60000))), ':0::1'), 'user@example.com'], today() + 30 FROM numbers(${EVENT_COUNT})`,
    });

    await client.insert({
      table: `${millionDatabase}.${new SecurityEvent().tableName}`,
      format: "JSONEachRow",
      values: [
        ["198.51.100.0", "the planted range's first address"],
        ["198.51.100.255", "the planted range's last address"],
        ["198.51.99.255", "just below the planted range"],
        [
          "2001:db8:abcd:ffff:ffff:ffff:ffff:ffff",
          "the planted IPv6 range's last address",
        ],
        ["2001:db8:abce::", "just above the planted IPv6 range"],
      ].map(([address, message]: Array<string>): JSONObject => {
        // After the bulk traffic: a window of their own reads them alone.
        return eventRow({
          projectId,
          time: new Date(now.getTime() - 2 * MINUTE),
          observables: [address!],
          message: message!,
        });
      }),
      clickhouse_settings: { wait_for_async_insert: 1 },
    });
  });

  afterAll(async (): Promise<void> => {
    services.forEach((service: ConnectableService, index: number): void => {
      if (originals[index]) {
        service.database = originals[index]!.database;
        service.databaseClient = originals[index]!.databaseClient;
        service.ingestDatabase = originals[index]!.ingestDatabase;
        service.ingestDatabaseClient = originals[index]!.ingestDatabaseClient;
      }
    });

    if (client) {
      await client.command({
        query: `DROP DATABASE IF EXISTS ${millionDatabase}`,
      });
    }

    for (const connection of connections) {
      await connection.database.disconnect();
    }

    // What #11518 asked to be measured, in the run's log.
    process.stdout.write(
      `\nThreat intel with ${RANGE_COUNT.toLocaleString("en-US")} ranges and ${EVENT_COUNT.toLocaleString("en-US")} events: ${timings.join("; ")}\n`,
    );
  });

  test.each([
    ["the current analyzer", 0],
    ["the older analyzer", 1],
  ])(
    "a check matches a million ranges' addresses in a few seconds, through %s",
    async (name: string, position: number) => {
      useConnection(connections[position]!);

      const started: number = Date.now();
      const matches: Array<IndicatorMatchGroup> =
        await ThreatIntelIndicatorService.findIndicatorMatches({
          projectId,
          feedId,
          startTime: new Date(now.getTime() - 30 * MINUTE),
          endTime: now,
          maxGroups: 10001,
        });
      const elapsed: number = Date.now() - started;

      timings.push(
        `a check, ${name}: ${elapsed} ms for ${matches.length} ranges matched`,
      );

      // More than half the random addresses are inside a range: the check reads its bound's worth.
      expect(matches.length).toBe(10001);

      // The planted events' own window: the planted ranges at their edges, and nothing else.
      const planted: Array<IndicatorMatchGroup> =
        await ThreatIntelIndicatorService.findIndicatorMatches({
          projectId,
          feedId,
          startTime: new Date(now.getTime() - 3 * MINUTE),
          endTime: now,
          maxGroups: 100,
        });

      expect(planted.map(describeMatch).sort()).toEqual(
        [
          `${LIST_RANGE_V4} (ipv4-addr, 90) in 2 events`,
          `${LIST_RANGE_V6} (ipv6-addr, 90) in 1 event`,
        ].sort(),
      );

      // Within the check's own time limit, with room to spare on a busy runner.
      expect(elapsed).toBeLessThan(60000);
    },
  );

  test.each([
    ["the current analyzer", 0],
    ["the older analyzer", 1],
  ])(
    "a batch of 1,000 addresses is looked up among a million ranges in well under a second's work, through %s",
    async (name: string, position: number) => {
      useConnection(connections[position]!);
      ThreatIntelEnricher.clearCaches();

      const addresses: Array<string> = [
        "198.51.100.77",
        "2001:db8:abcd:1::1",
        "198.51.99.255",
      ];

      for (let index: number = 0; addresses.length < 1000; index++) {
        // Inside the /24s, the /20s and the /16s, and IPv6 under 2600::/16.
        addresses.push(
          index % 4 === 0
            ? `1.${index % 200}.${index % 250}.9`
            : index % 4 === 1
              ? `25.${index % 200}.1.${index % 250}`
              : index % 4 === 2
                ? `100.${index % 200}.${index % 250}.1`
                : `2600:0:${(1 + (index % 4000)).toString(16)}:0::5`,
        );
      }

      const started: number = Date.now();
      const found: Array<ActiveIndicator> =
        await ThreatIntelIndicatorService.findActiveIndicatorsByValues({
          projectId,
          values: addresses,
          now: OneUptimeDate.getCurrentDate(),
        });
      const elapsed: number = Date.now() - started;

      timings.push(
        `a lookup of 1,000 addresses, ${name}: ${elapsed} ms for ${found.length} ranges found`,
      );

      const answers: Map<string, Array<string>> = new Map();

      for (const indicator of found) {
        const value: string = String(
          (indicator as unknown as Record<string, unknown>)["matchedValue"],
        );
        answers.set(value, [
          ...(answers.get(value) || []),
          indicator.indicatorValue,
        ]);
      }

      expect(answers.get("198.51.100.77")).toEqual([LIST_RANGE_V4]);
      expect(answers.get("2001:db8:abcd:1::1")).toEqual([LIST_RANGE_V6]);
      expect(answers.has("198.51.99.255")).toBe(false);
      // Every generated address is inside one of the million.
      expect(answers.size).toBe(999);

      expect(elapsed).toBeLessThan(30000);
    },
  );
  /*
   * What a check reads of the million (#12239): each window holds events
   * naming a given number of distinct addresses inside the /24s, spread
   * over the whole block, so each is in a stretch of the feed of its own.
   * A check across the feed reads every range, and its lengths, whatever
   * the window holds; a check from the window reads the window, and the
   * stretches of the feed its addresses' ranges are in.
   */
  test.each([
    ["the current analyzer", 0],
    ["the older analyzer", 1],
  ])(
    "a check reads the part of a million ranges its window's addresses are in, and nothing of them for a window with no events, through %s",
    async (name: string, position: number) => {
      useConnection(connections[position]!);

      const sizes: Array<number> = [10, 100, 1000];
      const minutesBefore: Record<number, number> = {
        10: 60,
        100: 50,
        1000: 40,
      };

      if (position === 0) {
        for (const size of sizes) {
          const time: Date = new Date(
            now.getTime() - minutesBefore[size]! * MINUTE,
          );

          await client.insert({
            table: `${millionDatabase}.${new SecurityEvent().tableName}`,
            format: "JSONEachRow",
            values: Array.from(
              { length: size },
              (_value: unknown, index: number): JSONObject => {
                // The index-th of `size` /24s spread over the 700,000, its .9.
                const block: number = Math.floor((index * 700000) / size);
                const address: number = 16777216 + block * 256 + 9;

                return eventRow({
                  projectId,
                  time,
                  observables: [
                    [
                      address >>> 24,
                      (address >>> 16) & 255,
                      (address >>> 8) & 255,
                      address & 255,
                    ].join("."),
                  ],
                  message: `one of ${size} addresses`,
                });
              },
            ),
            clickhouse_settings: { wait_for_async_insert: 1 },
          });
        }
      }

      const windowAround: (minutes: number) => FindIndicatorMatchesData = (
        minutes: number,
      ): FindIndicatorMatchesData => {
        return {
          projectId,
          feedId,
          startTime: new Date(now.getTime() - (minutes + 1) * MINUTE),
          endTime: new Date(now.getTime() - (minutes - 1) * MINUTE),
          maxGroups: 10001,
        };
      };

      const lines: Array<string> = [];

      // No events: the window's read alone; across the feed, the whole feed all the same.
      const noEvents: FindIndicatorMatchesData = {
        ...windowAround(0),
        startTime: new Date(now.getTime() + MINUTE),
        endTime: new Date(now.getTime() + 2 * MINUTE),
      };

      ThreatIntelIndicatorService.clearRangePrefixLengthsCache();

      const nothingAcrossFeed: CheckReading<Array<IndicatorMatchGroup>> =
        await readingOf(client, () => {
          return ThreatIntelIndicatorService.findIndicatorMatchesAcrossFeed(
            noEvents,
          );
        });
      const nothing: CheckReading<Array<IndicatorMatchGroup>> = await readingOf(
        client,
        () => {
          return ThreatIntelIndicatorService.findIndicatorMatches(noEvents);
        },
      );

      expect(nothingAcrossFeed.result).toEqual([]);
      expect(nothing.result).toEqual([]);
      expect(nothing.statements).toHaveLength(1);
      expect(nothing.statements.filter(readsIndicators)).toEqual([]);
      expect(nothing.rows).toBeLessThan(nothingAcrossFeed.rows);
      lines.push(
        `no events: ${nothing.rows} rows from the window, ${nothingAcrossFeed.rows} across the feed`,
      );

      const read: Array<number> = [];

      for (const size of sizes) {
        const window: FindIndicatorMatchesData = windowAround(
          minutesBefore[size]!,
        );

        // Across the feed, as every check read it: its range lengths read afresh, as each check read them.
        ThreatIntelIndicatorService.clearRangePrefixLengthsCache();

        const acrossFeed: CheckReading<Array<IndicatorMatchGroup>> =
          await readingOf(client, () => {
            return ThreatIntelIndicatorService.findIndicatorMatchesAcrossFeed(
              window,
            );
          });

        // From the window, as a check reads it: the lengths remembered from the last check.
        const fromWindow: CheckReading<Array<IndicatorMatchGroup>> =
          await readingOf(client, () => {
            return ThreatIntelIndicatorService.findIndicatorMatches(window);
          });

        // Each address is in its /24 alone; the same matches either way.
        expect(fromWindow.result).toHaveLength(size);
        expect(fromWindow.result.map(describeMatch).sort()).toEqual(
          acrossFeed.result.map(describeMatch).sort(),
        );

        // Every range is read at least once across the feed; from the window, never as much.
        expect(acrossFeed.rows).toBeGreaterThan(RANGE_COUNT);
        expect(fromWindow.rows).toBeLessThan(acrossFeed.rows);

        read.push(fromWindow.rows);
        lines.push(
          `${size} addresses: ${fromWindow.rows} rows from the window, ${acrossFeed.rows} across the feed`,
        );
      }

      timings.push(`rows read by a check, ${name}: ${lines.join("; ")}`);

      // What a window names, not the feed, is what a check reads: a few addresses, a small part of it.
      expect(read[0]!).toBeLessThan(RANGE_COUNT / 2);
      expect(read[0]!).toBeLessThanOrEqual(read[1]!);
      expect(read[1]!).toBeLessThanOrEqual(read[2]!);
    },
  );
});

describe("threat intel ranges ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
