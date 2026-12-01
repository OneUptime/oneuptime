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
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import AnalyticsTableEngine from "Common/Types/AnalyticsDatabase/AnalyticsTableEngine";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { CROWDSEC_ONEUPTIME_SCENARIO } from "Common/Types/SecurityEvent/CrowdSec/CrowdSecDecisions";
import NormalizedSecurityEvent from "Common/Types/SecurityEvent/NormalizedSecurityEvent";
import {
  ENRICHMENT_INDICATOR_ID_ATTRIBUTE,
  ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE,
  ENRICHMENT_MATCHED_ATTRIBUTE,
} from "Common/Types/SecurityEvent/ThreatIntelConstants";
import ThreatIntelFeedType, {
  THREAT_INTEL_CROWDSEC_BOUNCER_NAME,
  getCrowdSecDecisionIndicatorId,
} from "Common/Types/SecurityEvent/ThreatIntelFeedType";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import { readClickhouseDate } from "Common/Utils/SecurityEvent/Destinations/SecurityEventRecord";
import FakeCrowdSecDecisionStream from "Common/Tests/Server/Utils/SecurityEvent/ThreatIntel/FakeCrowdSecDecisionStream";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { MockedFunction } from "jest-mock";

/*
 * ------------------------------------------------------------------
 * A CROWDSEC FEED AGAINST A REAL CLICKHOUSE (#11521).
 *
 * The feed reads a Local API's decision stream - a fake that serves it as
 * CrowdSec v1.8.2 does (FakeCrowdSecDecisionStream) - through the poller's
 * own path, and what it writes is read back the ways production reads it:
 * the matcher's check of recent events, the tagging of events as they
 * arrive, and the lookup by value. A ban of an address and a blocklist's
 * range each match; a decision deleted in CrowdSec is let go through the
 * table's versions at the next poll; a decision that ends stops matching
 * on time, polled or not; OneUptime's own ban is never an indicator; and
 * another project's events are never this project's matches. All of it
 * twice: under ClickHouse's current analyzer and its older one.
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
import SecurityEventService from "Common/Server/Services/SecurityEventService";
import ThreatIntelFeedService from "Common/Server/Services/ThreatIntelFeedService";
import ThreatIntelIndicatorService, {
  ActiveIndicator,
  IndicatorMatchGroup,
} from "Common/Server/Services/ThreatIntelIndicatorService";
import ThreatIntelEnricher from "Common/Server/Utils/SecurityEvent/ThreatIntel/ThreatIntelEnricher";
import ThreatIntelFeedPoller from "Common/Server/Utils/SecurityEvent/ThreatIntel/ThreatIntelFeedPoller";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(240000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `threat_intel_crowdsec_test_${process.pid}_${Date.now()}`;

const SECOND: number = 1000;
const MINUTE: number = 60 * SECOND;
const HOUR: number = 60 * MINUTE;
const DAY: number = 24 * HOUR;

const BOUNCER_KEY: string = "a-bouncer-key-of-oneuptimes-own";

// The model's columns under a plain engine, as ThreatIntelClickhouse.test.ts builds them.
async function createTable(
  client: ClickhouseClient,
  clickhouse: ClickhouseDatabase,
  modelType: { new (): AnalyticsBaseModel },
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
    query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = ${engine} PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")})`,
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
    classUid: 3002,
    className: "Authentication",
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

function valuesOf(indicators: Array<ActiveIndicator>): Array<string> {
  return indicators
    .map((indicator: ActiveIndicator): string => {
      return indicator.indicatorValue;
    })
    .sort();
}

// A Bool column as JSONEachRow writes it: true, or 1 where it is a UInt8.
function isTrue(value: unknown): boolean {
  return value === true || value === 1 || value === "1" || value === "true";
}

interface StoredRow {
  stixId: string;
  indicatorType: string;
  indicatorValue: string;
  indicatorName: string;
  confidence: number;
  revoked: unknown;
  validUntil: string;
}

integration("a CrowdSec feed against ClickHouse (#11521)", () => {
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

    // Postgres: the feed row's bookkeeping, which each poll's test reads back.
    jest
      .spyOn(ThreatIntelFeedService, "updateOneById")
      .mockResolvedValue(undefined as never);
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
    const feedId: ObjectID = ObjectID.generate();
    let connection: Connection;
    let lapi: FakeCrowdSecDecisionStream;
    let feed: ThreatIntelFeed;
    let started: Date;
    const ids: Record<string, number> = {};

    function decisionId(name: string): string {
      return getCrowdSecDecisionIndicatorId(String(ids[name]));
    }

    function stored(): Promise<Array<StoredRow>> {
      return readJson<StoredRow>(
        connection.client,
        `SELECT stixId, indicatorType, indicatorValue, indicatorName, confidence, revoked, validUntil FROM ${database}.${new ThreatIntelIndicator().tableName} WHERE projectId = '${projectId.toString()}' AND feedId = '${feedId.toString()}' ORDER BY stixId, version`,
      );
    }

    /*
     * One poll as the poller makes it, with what it records on the feed's
     * row: the cursor goes back on the feed, as the row would keep it.
     */
    async function poll(): Promise<JSONObject> {
      const update: MockedFunction<
        typeof ThreatIntelFeedService.updateOneById
      > = jest.mocked(ThreatIntelFeedService.updateOneById);

      update.mockClear();

      await ThreatIntelFeedPoller.pollFeedFromSource(feed, {
        crowdSecFetch: lapi.fetch,
      });

      expect(update).toHaveBeenCalledTimes(1);

      const data: JSONObject = (
        update.mock.calls[0]![0] as { data: JSONObject }
      ).data;

      if (typeof data["cursor"] === "string") {
        feed.cursor = data["cursor"];
      }

      return data;
    }

    function matchesUntil(endTime: Date): Promise<Array<IndicatorMatchGroup>> {
      return ThreatIntelIndicatorService.findIndicatorMatches({
        projectId,
        feedId,
        startTime: new Date(started.getTime() - 30 * MINUTE),
        endTime,
        maxGroups: 100,
      });
    }

    beforeAll(async (): Promise<void> => {
      connection = connections[position]!;
      useConnection(connection);
      ThreatIntelEnricher.clearCaches();
      jest.mocked(logger.error).mockClear();
      started = OneUptimeDate.getCurrentDate();

      lapi = new FakeCrowdSecDecisionStream({ now: started });
      lapi.addBouncer(THREAT_INTEL_CROWDSEC_BOUNCER_NAME, BOUNCER_KEY);

      // CrowdSec's own detection: a ban of one address.
      ids["sshBan"] = lapi.addDecision({
        value: "203.0.113.10",
        durationInMs: 4 * HOUR,
      }).id;
      // A blocklist the Console subscribes the engine to: a range.
      ids["blocklistRange"] = lapi.addDecision({
        value: "198.51.100.0/24",
        scope: "Range",
        scenario: "lists:firehol_level1",
        origin: "lists",
        durationInMs: DAY,
      }).id;
      // The community blocklist: an IPv6 range.
      ids["communityRange"] = lapi.addDecision({
        value: "2001:db8:dead::/48",
        scope: "Range",
        scenario: "crowdsecurity/http-probing",
        origin: "CAPI",
        durationInMs: DAY,
      }).id;
      // OneUptime's own ban, from the project's blocklist: never intel.
      ids["ownBan"] = lapi.addDecision({
        value: "192.0.2.50",
        scenario: CROWDSEC_ONEUPTIME_SCENARIO,
        origin: "cscli",
        durationInMs: 7 * DAY,
      }).id;
      // One a person deletes, and one about to end.
      ids["deleted"] = lapi.addDecision({
        value: "203.0.113.20",
        durationInMs: 4 * HOUR,
      }).id;
      ids["ending"] = lapi.addDecision({
        value: "203.0.113.30",
        durationInMs: 2 * MINUTE,
      }).id;

      feed = new ThreatIntelFeed();
      feed._id = feedId.toString();
      feed.projectId = projectId;
      feed.name = "CrowdSec decisions";
      feed.feedType = ThreatIntelFeedType.CrowdSec;
      feed.apiRootUrl = "http://127.0.0.1:8080";
      feed.apiToken = BOUNCER_KEY;
      feed.indicatorConfidence = 70;
      feed.pollIntervalInMinutes = 5;
      feed.isEnabled = true;

      const inWindow: Date = new Date(started.getTime() - 5 * MINUTE);

      await connection.client.insert({
        table: `${database}.${new SecurityEvent().tableName}`,
        format: "JSONEachRow",
        values: [
          ["203.0.113.10", "the ssh-bf ban"],
          ["198.51.100.77", "inside the blocklist's range"],
          ["2001:db8:dead:1::1", "inside the community range"],
          ["192.0.2.50", "OneUptime's own ban"],
          ["203.0.113.20", "the decision a person deletes"],
          ["203.0.113.30", "the decision about to end"],
          ["198.51.101.1", "just past the blocklist's range"],
        ].map(([observable, message]: Array<string>): JSONObject => {
          return eventRow({
            projectId,
            time: inWindow,
            observables: [observable!, "vpn-gw-01"],
            message: message!,
          });
        }),
        clickhouse_settings: { wait_for_async_insert: 1 },
      });

      // Another project's sign-in from the banned address.
      await connection.client.insert({
        table: `${database}.${new SecurityEvent().tableName}`,
        format: "JSONEachRow",
        values: [
          eventRow({
            projectId: otherProjectId,
            time: inWindow,
            observables: ["203.0.113.10"],
            message: "another project",
          }),
        ],
        clickhouse_settings: { wait_for_async_insert: 1 },
      });
    });

    test("the first poll reads every decision in force as an indicator, and OneUptime's own ban as none", async () => {
      const recorded: JSONObject = await poll();

      expect(recorded["lastPollSummary"]).toBe(
        "Read every decision in force from CrowdSec: 5 indicators (2 address ranges).",
      );
      expect(recorded["lastError"]).toBeNull();
      expect(String(recorded["cursor"])).toMatch(
        /^crowdsec-stream:full-read@\d{4}-/,
      );

      // Asked as a bouncer starting up: every decision, none of OneUptime's.
      const asked: URL = lapi.requests[0]!.url;

      expect(asked.searchParams.get("startup")).toBe("true");
      expect(asked.searchParams.get("dedup")).toBe("false");
      expect(asked.searchParams.get("scenarios_not_containing")).toBe(
        "oneuptime/",
      );

      expect(
        (await stored()).map((row: StoredRow): string => {
          return `${row.stixId} ${row.indicatorType} ${row.indicatorValue} ${row.indicatorName} ${row.confidence}`;
        }),
      ).toEqual(
        [
          `${decisionId("sshBan")} ipv4-addr 203.0.113.10 crowdsecurity/ssh-bf 70`,
          `${decisionId("blocklistRange")} ipv4-addr 198.51.100.0/24 lists:firehol_level1 70`,
          `${decisionId("communityRange")} ipv6-addr 2001:db8:dead::/48 crowdsecurity/http-probing 70`,
          `${decisionId("deleted")} ipv4-addr 203.0.113.20 crowdsecurity/ssh-bf 70`,
          `${decisionId("ending")} ipv4-addr 203.0.113.30 crowdsecurity/ssh-bf 70`,
        ].sort(),
      );
    });

    test("each indicator ends when its decision does", async () => {
      const rows: Array<StoredRow> = await stored();
      const until: (name: string) => number = (name: string): number => {
        const row: StoredRow | undefined = rows.find(
          (candidate: StoredRow): boolean => {
            return candidate.stixId === decisionId(name);
          },
        );

        return readClickhouseDate(row!.validUntil)!.getTime();
      };

      // Read a moment after the decisions were made: their end, give or take the poll's own time.
      expect(
        Math.abs(until("sshBan") - (started.getTime() + 4 * HOUR)),
      ).toBeLessThan(MINUTE);
      expect(
        Math.abs(until("blocklistRange") - (started.getTime() + DAY)),
      ).toBeLessThan(MINUTE);
      expect(
        Math.abs(until("ending") - (started.getTime() + 2 * MINUTE)),
      ).toBeLessThan(MINUTE);
    });

    test("the matcher finds the events naming a banned address or one inside a banned range, and no other", async () => {
      const matches: Array<IndicatorMatchGroup> = await matchesUntil(
        OneUptimeDate.getCurrentDate(),
      );

      expect(matches.map(describeMatch).sort()).toEqual(
        [
          "203.0.113.10 (ipv4-addr, 70) in 1 event",
          "198.51.100.0/24 (ipv4-addr, 70) in 1 event",
          "2001:db8:dead::/48 (ipv6-addr, 70) in 1 event",
          "203.0.113.20 (ipv4-addr, 70) in 1 event",
          "203.0.113.30 (ipv4-addr, 70) in 1 event",
        ].sort(),
      );
      expect(logger.error).not.toHaveBeenCalled();
    });

    test("an arriving event is tagged with the decision it names; OneUptime's own ban and another project's events never", async () => {
      const events: Array<NormalizedSecurityEvent> = [
        { observables: ["198.51.100.200"], attributes: {} },
        { observables: ["203.0.113.10"], attributes: {} },
        { observables: ["192.0.2.50"], attributes: {} },
      ] as unknown as Array<NormalizedSecurityEvent>;

      await ThreatIntelEnricher.enrichNormalizedEvents({ projectId, events });

      expect(events[0]!.attributes[ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE]).toBe(
        "198.51.100.0/24",
      );
      expect(events[0]!.attributes[ENRICHMENT_INDICATOR_ID_ATTRIBUTE]).toBe(
        decisionId("blocklistRange"),
      );
      expect(events[1]!.attributes[ENRICHMENT_INDICATOR_ID_ATTRIBUTE]).toBe(
        decisionId("sshBan"),
      );
      expect(
        events[2]!.attributes[ENRICHMENT_MATCHED_ATTRIBUTE],
      ).toBeUndefined();

      // CrowdSec's decisions are this project's own: another's events never match them.
      const theirs: Array<NormalizedSecurityEvent> = [
        { observables: ["203.0.113.10"], attributes: {} },
      ] as unknown as Array<NormalizedSecurityEvent>;

      await ThreatIntelEnricher.enrichNormalizedEvents({
        projectId: otherProjectId,
        events: theirs,
      });

      expect(
        theirs[0]!.attributes[ENRICHMENT_MATCHED_ATTRIBUTE],
      ).toBeUndefined();
      expect(
        await ThreatIntelIndicatorService.findActiveIndicatorsByValues({
          projectId: otherProjectId,
          values: ["203.0.113.10", "198.51.100.77"],
          now: OneUptimeDate.getCurrentDate(),
        }),
      ).toEqual([]);
    });

    test("a decision deleted in CrowdSec stops matching at the next poll, which reads only what changed", async () => {
      // `cscli decisions delete --id`, and a new ban, before the next poll.
      lapi.deleteDecision(ids["deleted"]!);
      lapi.advance(10 * SECOND);
      ids["newBan"] = lapi.addDecision({
        value: "203.0.113.40",
        durationInMs: 4 * HOUR,
      }).id;

      const recorded: JSONObject = await poll();

      expect(recorded["lastPollSummary"]).toBe(
        "Read 1 new decision from CrowdSec, let go 1 indicator whose decision ended.",
      );
      // What changed: the cursor of the last full read stays.
      expect("cursor" in recorded).toBe(false);
      expect(lapi.requests[1]!.url.searchParams.get("startup")).toBe("false");

      const now: Date = OneUptimeDate.getCurrentDate();

      expect(
        valuesOf(
          await ThreatIntelIndicatorService.findActiveIndicatorsByValues({
            projectId,
            values: ["203.0.113.20", "203.0.113.40"],
            now,
          }),
        ),
      ).toEqual(["203.0.113.40"]);
      expect(
        (await matchesUntil(now)).map((match: IndicatorMatchGroup): string => {
          return match.indicatorValue;
        }),
      ).not.toContain("203.0.113.20");

      // The deletion is a newer version of the decision's own indicator.
      expect(
        (await stored())
          .filter((row: StoredRow): boolean => {
            return row.stixId === decisionId("deleted");
          })
          .map((row: StoredRow): boolean => {
            return isTrue(row.revoked);
          }),
      ).toEqual([false, true]);
    });

    test("a decision stops matching when it ends, polled or not", async () => {
      const now: Date = OneUptimeDate.getCurrentDate();
      const later: Date = new Date(now.getTime() + 10 * MINUTE);

      expect(
        valuesOf(
          await ThreatIntelIndicatorService.findActiveIndicatorsByValues({
            projectId,
            values: ["203.0.113.10", "203.0.113.30"],
            now,
          }),
        ),
      ).toEqual(["203.0.113.10", "203.0.113.30"]);
      // Ten minutes on, the two-minute ban has ended; the four-hour one has not.
      expect(
        valuesOf(
          await ThreatIntelIndicatorService.findActiveIndicatorsByValues({
            projectId,
            values: ["203.0.113.10", "203.0.113.30"],
            now: later,
          }),
        ),
      ).toEqual(["203.0.113.10"]);

      const values: Array<string> = (await matchesUntil(later)).map(
        (match: IndicatorMatchGroup): string => {
          return match.indicatorValue;
        },
      );

      expect(values).toContain("203.0.113.10");
      expect(values).not.toContain("203.0.113.30");
    });

    test("a poll with nothing new writes nothing", async () => {
      const before: number = (await stored()).length;

      lapi.advance(10 * SECOND);

      const recorded: JSONObject = await poll();

      expect(recorded["lastPollSummary"]).toBe(
        "Read 0 new decisions from CrowdSec.",
      );
      expect((await stored()).length).toBe(before);
    });

    test("a poll that fails clears the cursor, and the next reads every decision again without bringing back the deleted one", async () => {
      const update: MockedFunction<
        typeof ThreatIntelFeedService.updateOneById
      > = jest.mocked(ThreatIntelFeedService.updateOneById);

      jest
        .spyOn(ThreatIntelFeedService, "findAllBy")
        .mockResolvedValueOnce([feed] as never);
      lapi.unreachable = true;
      update.mockClear();

      await ThreatIntelFeedPoller.pollDueFeedsForProject(projectId);

      const failed: JSONObject = (
        update.mock.calls[0]![0] as { data: JSONObject }
      ).data;

      expect(String(failed["lastError"])).toContain(
        "The CrowdSec Local API could not be reached",
      );
      expect(failed["cursor"]).toBeNull();
      jest.mocked(logger.error).mockClear();

      // As the row keeps it: no cursor, so the next poll is a full read.
      feed.cursor = undefined as unknown as string;
      lapi.unreachable = false;
      lapi.advance(10 * SECOND);

      const recorded: JSONObject = await poll();

      expect(recorded["lastPollSummary"]).toBe(
        "Read every decision in force from CrowdSec: 5 indicators (2 address ranges).",
      );
      expect(
        lapi.requests[lapi.requests.length - 1]!.url.searchParams.get(
          "startup",
        ),
      ).toBe("true");

      const active: Array<ActiveIndicator> =
        await ThreatIntelIndicatorService.findActiveIndicatorsByValues({
          projectId,
          values: [
            "203.0.113.10",
            "203.0.113.20",
            "203.0.113.30",
            "203.0.113.40",
            "198.51.100.1",
            "2001:db8:dead::1",
            "192.0.2.50",
          ],
          now: OneUptimeDate.getCurrentDate(),
        });

      expect(valuesOf(active)).toEqual(
        [
          "203.0.113.10",
          "203.0.113.30",
          "203.0.113.40",
          "198.51.100.0/24",
          "2001:db8:dead::/48",
        ].sort(),
      );
      expect(logger.error).not.toHaveBeenCalled();
    });
  });
});

describe("threat intel CrowdSec ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
