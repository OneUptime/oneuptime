import {
  setTimeout as nodeSetTimeout,
  clearTimeout as nodeClearTimeout,
} from "timers";
import AnalyticsBaseModel from "../../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import SecurityEvent from "../../../../Models/AnalyticsModels/SecurityEvent";
import { ClickHouseClientConfigOptions } from "../../../../Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "../../../../Server/Infrastructure/ClickhouseDatabase";
import Semaphore from "../../../../Server/Infrastructure/Semaphore";
import { TelemetryServiceMetadata } from "../../../../Server/Services/OpenTelemetryIngestService";
import SecurityEventService from "../../../../Server/Services/SecurityEventService";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "../../../../Server/Utils/AnalyticsDatabase/StatementGenerator";
import CloudAuditSecurityEvents from "../../../../Server/Utils/SecurityEvent/CloudAudit/CloudAuditSecurityEvents";
import SecurityEventDedupe from "../../../../Server/Utils/SecurityEvent/SecurityEventDedupe";
import { buildSecurityEventDbRow } from "../../../../Server/Utils/SecurityEvent/SecurityEventRow";
import SecurityEventStoreOnce from "../../../../Server/Utils/SecurityEvent/SecurityEventStoreOnce";
import { getTelemetryStoredTimeRange } from "../../../../Server/Utils/SecurityEvent/TelemetryScan/SecurityTelemetryScanner";
import { CloudProvider } from "../../../../Types/Cloud/CloudPlatform";
import OneUptimeDate from "../../../../Types/Date";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import NormalizedSecurityEvent from "../../../../Types/SecurityEvent/NormalizedSecurityEvent";
import { SecurityTelemetrySourceKind } from "../../../../Types/SecurityEvent/SecurityTelemetrySource";
import StartAndEndTime from "../../../../Types/Time/StartAndEndTime";
import ServiceType from "../../../../Types/Telemetry/ServiceType";
import AwsSecurityHubNormalizer from "../../../../Utils/SecurityEvent/Connectors/AwsSecurityHubNormalizer";
import MicrosoftSentinelNormalizer from "../../../../Utils/SecurityEvent/Connectors/MicrosoftSentinelNormalizer";
import SecurityLogParser from "../../../../Utils/SecurityEvent/LogParsers/SecurityLogParser";
import { entraExport } from "../../../Utils/SecurityEvent/Connectors/EntraIdFixtures";
import { cloudTrailRecord } from "../../../Utils/SecurityEvent/LogParsers/LogParserFixtures";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * ------------------------------------------------------------------
 * THE DUPLICATE CHECK AGAINST A REAL CLICKHOUSE (#12238).
 *
 * Every way that stores a source's records asks SecurityEventDedupe which
 * of their ids the project already holds. The check read every event the
 * project keeps, from every source, for every thousand ids: the table is
 * sorted by (projectId, time, ...), and no time was in the read. It now
 * reads each id where its copy can be. This suite holds both halves of
 * that on the table's real layout (its columns, skip indexes, partitions
 * and sort key, a Distributed table over it, the check reading every
 * replica of the cluster):
 *
 *   - what one check reads (read_rows in system.query_log) follows the
 *     time its records span, not the days of history the project keeps:
 *     twice the history, the same rows read;
 *   - a record sent again is still found, however its first copy was
 *     stored: around its own time; stamped with when a row stored it (too
 *     old, ahead of the clock); stamped with when its normalizer read it
 *     (no time of its own) and read again more than a day later; under a
 *     time the source moves; stored by Cloud audit logs or by "Your logs",
 *     whichever came first; written by an earlier Data Security run; a
 *     user seen in two countries earlier that day;
 *   - a Microsoft Entra ID risky user's later change of risk is stored,
 *     not taken for a copy of the first (#12484).
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server,
 * credentials in the URL (its built-in "default" cluster is used):
 *
 *   docker run -d --rm --name dedupe-ch -p 18238:8123 \
 *     -e CLICKHOUSE_PASSWORD=test clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18238 \
 *     npx jest Tests/Server/Utils/SecurityEvent/SecurityEventDedupeClickhouseIntegration.test.ts
 *
 * The suite creates and drops only its own uniquely named database.
 * ------------------------------------------------------------------
 */

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(300000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `security_event_dedupe_${process.pid}_${Date.now()}`;

// The cluster a disposable server ships with, which the check's read of every replica names.
const CLUSTER: string = "default";

const MINUTE_MS: number = 60 * 1000;
const HOUR_MS: number = 60 * MINUTE_MS;
const DAY_MS: number = 24 * HOUR_MS;

// Events of the project's other sources, a day, in the history every check once read.
const HISTORY_ROWS_PER_DAY: number = 100000;

const projectId: ObjectID = ObjectID.generate();

const SERVICE: TelemetryServiceMetadata = {
  serviceName: "Security",
  primaryEntityId: new ObjectID("aaaaaaaa-aaaa-4aaa-8aaa-000000000001"),
  primaryEntityType: ServiceType.OpenTelemetry,
  dataRententionInDays: 400,
  serviceRetentionConfig: null,
  serviceRetentionInDays: null,
  projectRetentionConfig: null,
  projectRetentionInDays: 400,
} as unknown as TelemetryServiceMetadata;

type ConnectableService = {
  database: ClickhouseDatabase;
  databaseClient: ClickhouseClient | null;
  ingestDatabase: ClickhouseDatabase;
  ingestDatabaseClient: ClickhouseClient | null;
};

const service: ConnectableService =
  SecurityEventService as unknown as ConnectableService;

function ago(ms: number): Date {
  return new Date(Date.now() - ms);
}

function finding(overrides: JSONObject): JSONObject {
  return {
    SchemaVersion: "2018-10-08",
    Id: `arn:aws:securityhub:us-east-1:111122223333:finding/${ObjectID.generate().toString()}`,
    ProductArn: "arn:aws:securityhub:us-east-1::product/aws/guardduty",
    GeneratorId: "guardduty-detector",
    AwsAccountId: "111122223333",
    Types: ["TTPs/Initial Access/UnauthorizedAccess:EC2-SSHBruteForce"],
    Severity: { Label: "MEDIUM" },
    Title: "SSH brute force",
    Description: "SSH brute force against an instance.",
    ...overrides,
  };
}

function incident(properties: JSONObject): JSONObject {
  const name: string = ObjectID.generate().toString();

  return {
    id: `/subscriptions/s/resourceGroups/r/providers/Microsoft.OperationalInsights/workspaces/w/providers/Microsoft.SecurityInsights/incidents/${name}`,
    name,
    type: "Microsoft.SecurityInsights/incidents",
    properties: {
      title: "Password spray",
      severity: "Medium",
      status: "Active",
      ...properties,
    },
  };
}

// A batch's rows, as a row is built when it is stored at `storedAt`.
function rowsOf(
  events: Array<NormalizedSecurityEvent>,
  storedAt: Date,
): Array<JSONObject> {
  const clock: SpyInstance<typeof OneUptimeDate.getCurrentDate> = jest
    .spyOn(OneUptimeDate, "getCurrentDate")
    .mockReturnValue(storedAt);

  try {
    return events.map((normalized: NormalizedSecurityEvent): JSONObject => {
      return buildSecurityEventDbRow({
        normalized,
        projectId,
        serviceMetadata: SERVICE,
        retentionDays: 400,
      });
    });
  } finally {
    clock.mockRestore();
  }
}

// Stored the way the poller stores them: synchronously, every replica.
async function store(
  events: Array<NormalizedSecurityEvent>,
  storedAt: Date = new Date(),
): Promise<void> {
  await SecurityEventService.insertJsonRows(rowsOf(events, storedAt), {
    clickhouseSettings: { async_insert: 0, insert_distributed_sync: 1 },
  });
}

// The ids the project holds of these events, as each way that stores them asks.
async function findExisting(
  events: Array<NormalizedSecurityEvent>,
  options?: Parameters<typeof SecurityEventDedupe.lookupOf>[1],
): Promise<Set<string>> {
  return await SecurityEventDedupe.findExistingEventUids({
    projectId,
    vendorName: events[0]!.vendorName,
    productName: events[0]!.productName,
    ...SecurityEventDedupe.lookupOf(events, options),
  });
}

// The model's local table under a plain MergeTree, and the Distributed one in front of it.
async function createTables(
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

  await client.command({
    query: `CREATE TABLE ${database}.${model.tableName}Local (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")})`,
    query_params: columns.query_params,
  });
  await client.command({
    query: `CREATE TABLE ${database}.${model.tableName} AS ${database}.${model.tableName}Local ENGINE = Distributed('${CLUSTER}', '${database}', '${model.tableName}Local', rand())`,
  });
}

integration("the duplicate check against ClickHouse", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  let original: ConnectableService | null = null;
  const savedEnvironment: Record<string, string | undefined> = {};
  const table: string = `${database}.${new SecurityEvent().tableName}Local`;

  // Days of other sources' events, from `fromDaysAgo` back, a row every few seconds.
  async function addHistory(fromDaysAgo: number, days: number): Promise<void> {
    const rows: number = HISTORY_ROWS_PER_DAY * days;
    const stepMs: number = Math.floor(DAY_MS / HISTORY_ROWS_PER_DAY);

    await client.command({
      query: `INSERT INTO ${table} (projectId, time, eventUid, vendorName, productName, primaryEntityId) SELECT {projectId:String}, fromUnixTimestamp64Milli(toInt64({fromMs:Int64}) - toInt64(number) * ${stepMs}), concat('history-${fromDaysAgo}-', toString(number)), 'Vendor', ['Other source', 'Another source', 'Acme EDR'][number % 3 + 1], {serviceId:String} FROM numbers(${rows})`,
      query_params: {
        projectId: projectId.toString(),
        fromMs: Date.now() - fromDaysAgo * DAY_MS,
        serviceId: SERVICE.primaryEntityId.toString(),
      },
    });
    // One part a day, so two reads of the same days read the same granules.
    await client.command({ query: `OPTIMIZE TABLE ${table} FINAL` });
  }

  /*
   * The rows one check read, every read of it together: what
   * system.query_log says each read read.
   */
  async function rowsReadBy(check: () => Promise<unknown>): Promise<number> {
    const queryIds: Array<string> = [];
    const execute: typeof SecurityEventService.executeQuery =
      SecurityEventService.executeQuery.bind(SecurityEventService);
    const spy: SpyInstance<typeof SecurityEventService.executeQuery> = jest
      .spyOn(SecurityEventService, "executeQuery")
      .mockImplementation(
        (
          statement: Parameters<typeof SecurityEventService.executeQuery>[0],
          options?: Parameters<typeof SecurityEventService.executeQuery>[1],
        ): ReturnType<typeof SecurityEventService.executeQuery> => {
          const queryId: string = `dedupe-${ObjectID.generate().toString()}`;
          queryIds.push(queryId);
          return execute(statement, { ...options, queryId });
        },
      );

    try {
      await check();
    } finally {
      spy.mockRestore();
    }

    await client.command({ query: "SYSTEM FLUSH LOGS" });

    const result: { json: () => Promise<unknown> } = await client.query({
      query: `SELECT sum(read_rows) AS rows, count() AS reads FROM system.query_log WHERE type = 'QueryFinish' AND is_initial_query AND query_id IN {ids:Array(String)}`,
      query_params: { ids: queryIds },
      format: "JSONEachRow",
    });
    const [row] = (await result.json()) as Array<{
      rows: string;
      reads: string;
    }>;

    expect(Number(row!.reads)).toBe(queryIds.length);

    return Number(row!.rows);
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

    // The cluster and database the check names.
    for (const [key, value] of [
      ["CLICKHOUSE_CLUSTER_NAME", CLUSTER],
      ["CLICKHOUSE_DATABASE", database],
    ] as Array<[string, string]>) {
      savedEnvironment[key] = process.env[key];
      process.env[key] = value;
    }

    const options: ClickHouseClientConfigOptions = {
      url: `${url.protocol}//${url.host}`,
      username: decodeURIComponent(url.username) || "default",
      password: decodeURIComponent(url.password),
      request_timeout: 240000,
    };

    const bootstrap: ClickhouseDatabase = new ClickhouseDatabase(options);
    const bootstrapClient: ClickhouseClient = await bootstrap.connect(options);
    await bootstrapClient.command({
      query: `CREATE DATABASE IF NOT EXISTS ${database}`,
    });
    await bootstrap.disconnect();

    const databaseOptions: ClickHouseClientConfigOptions = {
      ...options,
      database: database,
    };

    clickhouse = new ClickhouseDatabase(databaseOptions);
    client = await clickhouse.connect(databaseOptions);

    await createTables(client, clickhouse, SecurityEvent);

    original = {
      database: service.database,
      databaseClient: service.databaseClient,
      ingestDatabase: service.ingestDatabase,
      ingestDatabaseClient: service.ingestDatabaseClient,
    };

    service.database = clickhouse;
    service.databaseClient = client;
    service.ingestDatabase = clickhouse;
    service.ingestDatabaseClient = client;

    // A project that keeps a fortnight of its sources' events.
    await addHistory(0, 15);
  });

  afterEach((): void => {
    jest.useRealTimers();
  });

  afterAll(async (): Promise<void> => {
    if (original) {
      Object.assign(service, original);
    }

    for (const [key, value] of Object.entries(savedEnvironment)) {
      if (value === undefined) {
        delete process.env[key];
      } else {
        process.env[key] = value;
      }
    }

    if (client) {
      await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
    }

    if (clickhouse) {
      await clickhouse.disconnect();
    }

    jest.restoreAllMocks();
  });

  /*
   * The issue's third acceptance check: one check's rows read follow the
   * time its records span, not the days the project keeps.
   */
  test("one check reads the rows around its records, not the project's history: twice the history, the same rows read", async () => {
    // A poll's thousand detections, over the last hour.
    const batch: Array<NormalizedSecurityEvent> = Array.from(
      { length: 1000 },
      (_value: unknown, index: number): NormalizedSecurityEvent => {
        return AwsSecurityHubNormalizer.normalize(
          finding({
            CreatedAt: ago(index * 3600).toISOString(),
          }),
        );
      },
    );
    const ids: Array<string> = batch.map(
      (made: NormalizedSecurityEvent): string => {
        return made.eventUid;
      },
    );
    const vendorName: string = batch[0]!.vendorName;
    const productName: string = batch[0]!.productName;

    const byTime: number = await rowsReadBy(async (): Promise<void> => {
      expect(await findExisting(batch)).toEqual(new Set());
    });
    // The same ids with no time to read by: what every check read before.
    const everything: number = await rowsReadBy(async (): Promise<void> => {
      await SecurityEventDedupe.findExistingEventUids({
        projectId,
        vendorName,
        productName,
        ids,
      });
    });

    expect(everything).toBeGreaterThan(0.9 * 15 * HISTORY_ROWS_PER_DAY);
    expect(byTime).toBeLessThan(everything / 20);

    // Another fortnight kept: the check by time reads what it read before.
    await addHistory(15, 15);

    const byTimeLater: number = await rowsReadBy(async (): Promise<void> => {
      expect(await findExisting(batch)).toEqual(new Set());
    });
    const everythingLater: number = await rowsReadBy(
      async (): Promise<void> => {
        await SecurityEventDedupe.findExistingEventUids({
          projectId,
          vendorName,
          productName,
          ids,
        });
      },
    );

    expect(everythingLater).toBeGreaterThan(0.9 * 30 * HISTORY_ROWS_PER_DAY);
    expect(byTimeLater).toBe(byTime);

    // Printed so a run shows the numbers the issue asked about.
    process.stdout.write(
      `\nOne check of 1,000 records spanning an hour, rows read: by time ${byTime} (${byTimeLater} with twice the history); across everything ${everything} (${everythingLater} with twice the history).\n`,
    );
  });

  test("a record sent again is found around its own time; another id, or another source's, is not", async () => {
    const first: NormalizedSecurityEvent = AwsSecurityHubNormalizer.normalize(
      finding({ CreatedAt: ago(3 * DAY_MS).toISOString() }),
    );

    await store([first]);

    const again: NormalizedSecurityEvent = AwsSecurityHubNormalizer.normalize(
      finding({ Id: first.eventUid, CreatedAt: first.time.toISOString() }),
    );
    const other: NormalizedSecurityEvent = AwsSecurityHubNormalizer.normalize(
      finding({ CreatedAt: first.time.toISOString() }),
    );

    expect(await findExisting([again, other])).toEqual(
      new Set([first.eventUid]),
    );
    expect(
      await findExisting([{ ...again, productName: "Another product" }]),
    ).toEqual(new Set());
  });

  test("a record a row stamped with when it was stored - older than a row keeps - is found when it comes again a day later", async () => {
    const old: NormalizedSecurityEvent = AwsSecurityHubNormalizer.normalize(
      finding({ CreatedAt: ago(400 * DAY_MS).toISOString() }),
    );

    // Stored a day ago, at that day's time: the row could not keep its own.
    await store([old], ago(DAY_MS));

    expect(await findExisting([old])).toEqual(new Set([old.eventUid]));
  });

  test("a record its normalizer stamped with when it read it - the source gave no time - is found when read again more than a day later", async () => {
    const raw: JSONObject = finding({});
    const now: NormalizedSecurityEvent =
      AwsSecurityHubNormalizer.normalize(raw);

    expect(now.storedTimeRange).toBeNull();

    // The first read, two days ago, stamped it with its own time.
    await store([{ ...now, time: ago(2 * DAY_MS) }], ago(2 * DAY_MS));

    expect(await findExisting([now])).toEqual(new Set([now.eventUid]));
  });

  test("an incident dated by the time the source moves as it changes is found after it moved", async () => {
    const properties: JSONObject = {
      lastModifiedTimeUtc: ago(3 * DAY_MS).toISOString(),
    };
    const raw: JSONObject = incident(properties);
    const before: NormalizedSecurityEvent =
      MicrosoftSentinelNormalizer.normalize(raw);

    await store([before]);

    const after: NormalizedSecurityEvent =
      MicrosoftSentinelNormalizer.normalize({
        ...raw,
        properties: {
          ...(raw["properties"] as JSONObject),
          lastModifiedTimeUtc: ago(HOUR_MS).toISOString(),
        },
      });

    expect(after.eventUid).toBe(before.eventUid);
    expect(await findExisting([after])).toEqual(new Set([before.eventUid]));
  });

  test("a record from a clock that runs ahead, stamped when an earlier read stored it, is found", async () => {
    const ahead: NormalizedSecurityEvent = AwsSecurityHubNormalizer.normalize(
      finding({ CreatedAt: ago(-45 * MINUTE_MS).toISOString() }),
    );

    // Twenty minutes ago it was more than an hour ahead: stored at that time.
    await store([ahead], ago(20 * MINUTE_MS));

    expect(await findExisting([ahead])).toEqual(new Set([ahead.eventUid]));
  });

  test("Cloud audit logs and Your logs store a CloudTrail record once, whichever reads it first", async () => {
    jest.spyOn(Semaphore, "lock").mockResolvedValue({} as never);
    jest.spyOn(Semaphore, "release").mockResolvedValue(undefined as never);

    const storeOnce: (
      events: Array<NormalizedSecurityEvent>,
    ) => Promise<Array<NormalizedSecurityEvent>> = (
      events: Array<NormalizedSecurityEvent>,
    ): Promise<Array<NormalizedSecurityEvent>> => {
      return SecurityEventStoreOnce.storeNew({
        projectId,
        group: {
          vendorName: events[0]!.vendorName,
          productName: events[0]!.productName,
          events,
        },
        insert: async (
          fresh: Array<NormalizedSecurityEvent>,
        ): Promise<void> => {
          await store(fresh);
        },
      });
    };
    const fromLogs: (record: JSONObject) => NormalizedSecurityEvent = (
      record: JSONObject,
    ): NormalizedSecurityEvent => {
      return SecurityLogParser.parse({
        body: JSON.stringify(record),
        attributes: {},
        time: new Date(),
        logId: ObjectID.generate().toString(),
      })[0]!;
    };
    const fromAccount: (
      record: JSONObject,
      now: Date,
    ) => NormalizedSecurityEvent = (
      record: JSONObject,
      now: Date,
    ): NormalizedSecurityEvent => {
      return CloudAuditSecurityEvents.parseRecords({
        provider: CloudProvider.AWS,
        records: [{ accountId: "111122223333", record }],
        now,
      })[0]!;
    };

    // The logs first, at the record's time; then the account's read, stamped now.
    const first: JSONObject = cloudTrailRecord({
      eventID: ObjectID.generate().toString(),
      eventTime: ago(3 * HOUR_MS).toISOString(),
    });

    expect(await storeOnce([fromLogs(first)])).toHaveLength(1);
    expect(await storeOnce([fromAccount(first, new Date())])).toHaveLength(0);

    // The account's read first, stamped an hour ago; then the logs, at the record's time.
    const second: JSONObject = cloudTrailRecord({
      eventID: ObjectID.generate().toString(),
      eventTime: ago(5 * HOUR_MS).toISOString(),
    });

    expect(await storeOnce([fromAccount(second, ago(HOUR_MS))])).toHaveLength(
      1,
    );
    expect(await storeOnce([fromLogs(second)])).toHaveLength(0);
  });

  /*
   * #12484: Azure exports a Microsoft Entra ID risky user again, under the
   * same id, each time the user's risk changes. Every change was stored
   * under the user's id, so the check took each later one for a copy of
   * the first and dropped it: an escalation never reached detections,
   * cases or forwarding. Each change is now an event of its own, its id
   * saying when the risk changed, looked for around that time - and a
   * change stored under the user's id before is still found, at its time.
   */
  test("a risky user's later changes of risk are stored; the same export read again, and a change stored under the user's id before, are not", async () => {
    jest.spyOn(Semaphore, "lock").mockResolvedValue({} as never);
    jest.spyOn(Semaphore, "release").mockResolvedValue(undefined as never);

    const userId: string = ObjectID.generate().toString();
    const exportOf: (changedAt: Date, properties?: JSONObject) => JSONObject = (
      changedAt: Date,
      properties: JSONObject = {},
    ): JSONObject => {
      return entraExport(
        "RiskyUsers",
        {
          id: userId,
          isDeleted: false,
          isProcessing: false,
          riskLastUpdatedDateTime: changedAt.toISOString(),
          riskLevel: "low",
          riskState: "atRisk",
          riskDetail: "none",
          userDisplayName: "Alice Example",
          userPrincipalName: "alice@contoso.example",
          ...properties,
        },
        { time: changedAt.toISOString() },
      );
    };
    // One line of "Your logs", holding these exports.
    const fromLogs: (
      records: Array<JSONObject>,
    ) => Array<NormalizedSecurityEvent> = (
      records: Array<JSONObject>,
    ): Array<NormalizedSecurityEvent> => {
      return SecurityLogParser.parse({
        body: JSON.stringify({ records }),
        attributes: {},
        time: new Date(),
        logId: ObjectID.generate().toString(),
      });
    };
    const storeOnce: (
      events: Array<NormalizedSecurityEvent>,
    ) => Promise<Array<string>> = async (
      events: Array<NormalizedSecurityEvent>,
    ): Promise<Array<string>> => {
      const fresh: Array<NormalizedSecurityEvent> =
        await SecurityEventStoreOnce.storeNew({
          projectId,
          group: {
            vendorName: events[0]!.vendorName,
            productName: events[0]!.productName,
            events,
          },
          insert: async (
            inserted: Array<NormalizedSecurityEvent>,
          ): Promise<void> => {
            await store(inserted);
          },
        });

      return fresh.map((event: NormalizedSecurityEvent): string => {
        return event.eventUid;
      });
    };
    const changeId: (changedAt: Date) => string = (changedAt: Date): string => {
      return `entra:risk:${userId}:${changedAt.toISOString()}`;
    };

    const firstAt: Date = ago(3 * HOUR_MS);
    const laterAt: Date = ago(HOUR_MS);
    const lastAt: Date = ago(10 * MINUTE_MS);

    // The first change, stored as every change was before #12484: under the user's id.
    const first: NormalizedSecurityEvent = fromLogs([exportOf(firstAt)])[0]!;

    expect(first.eventUid).toBe(changeId(firstAt));
    await store([
      { ...first, eventUid: `entra:risk:${userId}`, eventUidAliases: [] },
    ]);

    // Its export read again, and the change to high risk, in one line: the change alone is stored.
    const both: Array<NormalizedSecurityEvent> = fromLogs([
      exportOf(firstAt),
      exportOf(laterAt, { riskLevel: "high" }),
    ]);

    // Each looked for around its own time, not across everything kept.
    for (const event of both) {
      expect(event.storedTimeRange).toBeUndefined();
      expect(
        SecurityEventDedupe.getStoredTimeRange(event, { now: new Date() }),
      ).not.toBeNull();
    }

    expect(await storeOnce(both)).toEqual([changeId(laterAt)]);
    // The same export again: nothing new.
    expect(
      await storeOnce(fromLogs([exportOf(laterAt, { riskLevel: "high" })])),
    ).toEqual([]);
    // Confirmed compromised: stored.
    expect(
      await storeOnce(
        fromLogs([
          exportOf(lastAt, {
            riskLevel: "high",
            riskState: "confirmedCompromised",
          }),
        ]),
      ),
    ).toEqual([changeId(lastAt)]);

    const result: { json: () => Promise<unknown> } = await client.query({
      query: `SELECT eventUid, severityName FROM ${table} WHERE projectId = {projectId:String} AND startsWith(eventUid, {prefix:String}) ORDER BY time`,
      query_params: {
        projectId: projectId.toString(),
        prefix: `entra:risk:${userId}`,
      },
      format: "JSONEachRow",
    });

    expect(await result.json()).toEqual([
      { eventUid: `entra:risk:${userId}`, severityName: "Low" },
      { eventUid: changeId(laterAt), severityName: "High" },
      { eventUid: changeId(lastAt), severityName: "Critical" },
    ]);
  });

  test("a change an earlier Data Security run wrote, stamped when it wrote it, is found by the next run", async () => {
    const changedAt: Date = ago(2 * HOUR_MS);
    const written: (recordedAt: Date) => NormalizedSecurityEvent = (
      recordedAt: Date,
    ): NormalizedSecurityEvent => {
      // As buildDataStoreChangeEvent writes one.
      return {
        ...AwsSecurityHubNormalizer.normalize(finding({})),
        eventUid: "data-store-change:cloudtrail:e1",
        vendorName: "OneUptime",
        productName: "Data Security",
        time: recordedAt,
        storedTimeRange: { startTime: changedAt, endTime: recordedAt },
      };
    };

    await store([written(ago(HOUR_MS))]);

    expect(await findExisting([written(new Date())])).toEqual(
      new Set(["data-store-change:cloudtrail:e1"]),
    );
  });

  test("a user seen in two countries is found all that UTC day", async () => {
    const day: Date = new Date(
      Math.floor(ago(3 * DAY_MS).getTime() / DAY_MS) * DAY_MS,
    );
    const seen: (time: Date) => NormalizedSecurityEvent = (
      time: Date,
    ): NormalizedSecurityEvent => {
      return {
        ...AwsSecurityHubNormalizer.normalize(finding({})),
        eventUid: `rum:user-in-two-countries:u1:DE-US:${day.toISOString().slice(0, 10)}`,
        vendorName: "OneUptime",
        productName: "OneUptime Sessions",
        time,
        storedTimeRange: undefined,
      };
    };

    await store([seen(new Date(day.getTime() + 30 * MINUTE_MS))]);

    const now: Date = new Date();
    const later: NormalizedSecurityEvent = seen(
      new Date(day.getTime() + 18 * HOUR_MS),
    );

    expect(
      await findExisting([later], {
        now,
        alsoStoredBetween: (
          made: NormalizedSecurityEvent,
        ): StartAndEndTime | undefined => {
          return getTelemetryStoredTimeRange({
            kind: SecurityTelemetrySourceKind.RumSessions,
            event: made,
            now,
          });
        },
      }),
    ).toEqual(new Set([later.eventUid]));
  });

  /*
   * What the bound gives up, said plainly: a record with a time of its own
   * is only looked for around it. A copy of the same id stored days from
   * it - which no way of storing it makes - is not found.
   */
  test("a copy of an id days away from where its record's time says it can be is not read", async () => {
    const elsewhere: NormalizedSecurityEvent =
      AwsSecurityHubNormalizer.normalize(
        finding({ CreatedAt: ago(HOUR_MS).toISOString() }),
      );

    await store([{ ...elsewhere, time: ago(5 * DAY_MS) }]);

    expect(await findExisting([elsewhere])).toEqual(new Set());
  });
});
