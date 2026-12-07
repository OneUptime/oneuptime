import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import SecurityEvent from "Common/Models/AnalyticsModels/SecurityEvent";
import SecurityEventDestination from "Common/Models/DatabaseModels/SecurityEventDestination";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import {
  ClickHouseSettings,
  Results,
} from "Common/Server/Services/AnalyticsDatabaseService";
import SecurityEventDestinationService from "Common/Server/Services/SecurityEventDestinationService";
import SecurityEventService from "Common/Server/Services/SecurityEventService";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import SecurityEventForwarder, {
  FORWARD_PAGE_SIZE,
  FORWARD_SETTLE_IN_SECONDS,
  FORWARD_WINDOW_IN_SECONDS,
  SecurityEventForwardResult,
} from "Common/Server/Utils/SecurityEvent/Destinations/SecurityEventForwarder";
import {
  SecurityEventSendResult,
  SecurityEventSender,
} from "Common/Server/Utils/SecurityEvent/Destinations/Types";
import { SecurityProjectWorkLease } from "Common/Server/Utils/SecurityEvent/SecurityProjectWork";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { getSecurityEventDestinationDefinition } from "Common/Types/SecurityEvent/Destinations/SecurityEventDestinationCatalog";
import SecurityEventDestinationProvider from "Common/Types/SecurityEvent/Destinations/SecurityEventDestinationProvider";
import SecurityEventDestinationScope from "Common/Types/SecurityEvent/Destinations/SecurityEventDestinationScope";
import { SETUP_TEST_PRODUCT_NAME } from "Common/Types/SecurityEvent/SecuritySetupTest";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import {
  SECURITY_EVENT_RECORD_COLUMNS,
  SecurityEventRecord,
} from "Common/Utils/SecurityEvent/Destinations/SecurityEventRecord";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * ------------------------------------------------------------------
 * A Security Event Destination's send, read against a real ClickHouse
 * server (#12243): every event of a window once, in the order ClickHouse
 * keeps arrivals - ties within a second included - a send that stops
 * going on from the event after the last it delivered, and what a
 * window's pages read: each from where the last ended, never an offset.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server,
 * credentials in the URL:
 *
 *   docker run -d --rm --name forwarder-ch -p 18243:8123 \
 *     -e CLICKHOUSE_PASSWORD=test clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18243 \
 *     npx jest Tests/Workers/SecurityEventForwarderClickhouse.test.ts
 *
 * The suite creates and drops only its own uniquely named database. The
 * App Test workflow provides the server, and the guard at the bottom
 * fails the run there if it ever goes missing.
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

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(600000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `security_event_forwarder_test_${process.pid}_${Date.now()}`;

const SECOND: number = 1000;
const MINUTE: number = 60 * SECOND;
const HOUR: number = 60 * MINUTE;

const TABLE_NAME: string = new SecurityEvent().tableName;

/*
 * The clock the sends run on: on the hour, two hours back, so every window
 * sits the same way on every run. A send has one window to read, the five
 * minutes from CURSOR, which end where the settled events do.
 */
const NOW: Date = new Date(Math.floor(Date.now() / HOUR) * HOUR - 2 * HOUR);
const UNTIL: Date = new Date(
  NOW.getTime() - FORWARD_SETTLE_IN_SECONDS * SECOND,
);
const CURSOR: Date = new Date(
  UNTIL.getTime() - FORWARD_WINDOW_IN_SECONDS * SECOND,
);

interface Connection {
  name: string;
  database: ClickhouseDatabase;
  client: ClickhouseClient;
}

type ConnectableService = {
  database: ClickhouseDatabase;
  databaseClient: ClickhouseClient | null;
};

const service: ConnectableService =
  SecurityEventService as unknown as ConnectableService;

function useConnection(connection: Connection): void {
  service.database = connection.database;
  service.databaseClient = connection.client;
}

async function readJson<T>(
  client: ClickhouseClient,
  query: string,
  queryParams: Record<string, unknown> = {},
): Promise<Array<T>> {
  const result: { json: () => Promise<unknown> } = await client.query({
    query: query,
    query_params: queryParams,
    format: "JSONEachRow",
  });

  return (await result.json()) as Array<T>;
}

// The model's own table under a plain MergeTree, its index on createdAt included.
async function createTable(
  client: ClickhouseClient,
  clickhouse: ClickhouseDatabase,
): Promise<void> {
  const model: AnalyticsBaseModel = new SecurityEvent();
  const generator: StatementGenerator<AnalyticsBaseModel> =
    new StatementGenerator<AnalyticsBaseModel>({
      modelType: SecurityEvent,
      database: clickhouse,
    });
  const columns: Statement = generator.toColumnsCreateStatement(
    model.tableColumns,
  );

  await client.command({
    query: `CREATE TABLE ${database}.${TABLE_NAME} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")})`,
    query_params: columns.query_params,
  });
}

interface ArrivingEvent {
  id: string;
  arrivedAt: Date;
}

/*
 * `count` events arriving `perSecond` to a second from the second after
 * `from`, each with an id of its own: ids at random, so the events of a
 * second are not kept in the order they were made.
 */
function arriving(data: {
  from: Date;
  count: number;
  perSecond: number;
}): Array<ArrivingEvent> {
  const list: Array<ArrivingEvent> = [];

  for (let index: number = 0; index < data.count; index++) {
    list.push({
      id: ObjectID.generate().toString(),
      arrivedAt: new Date(
        data.from.getTime() + (1 + Math.floor(index / data.perSecond)) * SECOND,
      ),
    });
  }

  return list;
}

function eventRow(projectId: ObjectID, event: ArrivingEvent): JSONObject {
  return {
    _id: event.id,
    projectId: projectId.toString(),
    primaryEntityId: projectId.toString(),
    primaryEntityType: ServiceType.OpenTelemetry,
    // On time: it happened two seconds before it arrived.
    time: OneUptimeDate.toClickhouseDateTime64(
      new Date(event.arrivedAt.getTime() - 2 * SECOND),
    ),
    createdAt: OneUptimeDate.toClickhouseDateTime(event.arrivedAt),
    eventUid: `uid-${event.id}`,
    categoryUid: 2,
    classUid: 2004,
    className: "Detection Finding",
    severityId: 3,
    severityName: "Medium",
    vendorName: "OneUptime",
    productName: "OneUptime Detections",
    message: `An event that arrived at ${event.arrivedAt.toISOString()}, with a message of the length a finding's has, so a page reads columns of the width a real one does.`,
    observables: ["203.0.113.7", "evil.example"],
    attributes: {
      "oneuptime.rule.name": "A rule",
      "oneuptime.event.id": event.id,
    },
    attributeKeys: ["oneuptime.rule.name", "oneuptime.event.id"],
    retentionDate: OneUptimeDate.toClickhouseDateTime(
      new Date(NOW.getTime() + 30 * 24 * HOUR),
    ),
  };
}

async function insert(
  client: ClickhouseClient,
  projectId: ObjectID,
  events: Array<ArrivingEvent>,
): Promise<void> {
  await client.insert({
    table: `${database}.${TABLE_NAME}`,
    format: "JSONEachRow",
    values: events.map((event: ArrivingEvent): JSONObject => {
      return eventRow(projectId, event);
    }),
  });
}

// A project's events in the order ClickHouse keeps arrivals: by second, then by _id.
async function inArrivalOrder(
  client: ClickhouseClient,
  projectId: ObjectID,
): Promise<Array<string>> {
  const rows: Array<{ id: string }> = await readJson<{ id: string }>(
    client,
    `SELECT _id AS id FROM ${database}.${TABLE_NAME} WHERE projectId = {projectId:String} AND createdAt > {after:DateTime} AND createdAt <= {until:DateTime} ORDER BY createdAt ASC, _id ASC`,
    {
      projectId: projectId.toString(),
      after: OneUptimeDate.toClickhouseDateTime(CURSOR),
      until: OneUptimeDate.toClickhouseDateTime(UNTIL),
    },
  );

  return rows.map((row: { id: string }): string => {
    return row.id;
  });
}

// A SIEM that takes what it is sent, and can be told to stop part way.
class FakeSender implements SecurityEventSender {
  public sent: Array<string> = [];
  public stopAfter: number | null = null;

  public validateSettings(): void {
    // Nothing to check.
  }

  public async send(data: {
    events: Array<SecurityEventRecord>;
  }): Promise<SecurityEventSendResult> {
    const result: SecurityEventSendResult = {
      processed: 0,
      sent: 0,
      rejected: 0,
      rejectionReason: "",
      requests: 1,
      failure: "",
      failureStatus: null,
    };

    for (const event of data.events) {
      if (this.stopAfter !== null && this.sent.length >= this.stopAfter) {
        result.failure = "The SIEM did not accept the events (HTTP 503).";
        result.failureStatus = 503;
        return result;
      }

      this.sent.push(event.id);
      result.sent++;
      result.processed++;
    }

    return result;
  }

  public async sendTestEvent(): Promise<void> {
    // Not used by the forwarder.
  }
}

function destinationOf(
  projectId: ObjectID,
  lastSendResult?: JSONObject | undefined,
): SecurityEventDestination {
  const destination: SecurityEventDestination = new SecurityEventDestination();
  destination.id = ObjectID.generate();
  destination.projectId = projectId;
  destination.provider = SecurityEventDestinationProvider.GoogleSecOps;
  destination.sendScope = SecurityEventDestinationScope.AllEvents;
  destination.cursor = CURSOR.toISOString();

  if (lastSendResult) {
    destination.lastSendResult = lastSendResult;
  }

  return destination;
}

// What a statement made ClickHouse read, from the statistics it answers a FORMAT JSON read with.
interface StatementCost {
  statement: string;
  rows: number;
  bytes: number;
}

interface JsonReadBody {
  data?: Array<unknown>;
  statistics?: { rows_read?: number; bytes_read?: number };
}

function costOf(statement: string, body: JsonReadBody): StatementCost {
  return {
    statement,
    rows: Number(body.statistics?.rows_read || 0),
    bytes: Number(body.statistics?.bytes_read || 0),
  };
}

function rowsReadBy(costs: Array<StatementCost>): number {
  return costs.reduce((total: number, cost: StatementCost): number => {
    return total + cost.rows;
  }, 0);
}

function bytesReadBy(costs: Array<StatementCost>): number {
  return costs.reduce((total: number, cost: StatementCost): number => {
    return total + cost.bytes;
  }, 0);
}

/*
 * What a statement of a send reads: a window's first page; where its next
 * pages end; a page between two of those ends; or a page from a place with
 * no end found after it.
 */
function kindOf(statement: string): string {
  if (statement.includes("arrivalPosition")) {
    return "where the pages end";
  }

  if (statement.includes("OR _id <=")) {
    return "a page between two ends";
  }

  if (statement.includes("OR _id >")) {
    return "a page past the last end";
  }

  return "the first page";
}

// What one send read: its statements, and what ClickHouse read for each.
interface SendReading {
  result: SecurityEventForwardResult;
  statements: Array<string>;
  costs: Array<StatementCost>;
}

// A send of one destination, each of its statements' cost taken from its answer.
async function readingOfSend(data: {
  destination: SecurityEventDestination;
  sender: SecurityEventSender;
  lease?: SecurityProjectWorkLease | undefined;
}): Promise<SendReading> {
  const statements: Array<string> = [];
  const costs: Array<StatementCost> = [];
  const execute: typeof SecurityEventService.executeQuery =
    SecurityEventService.executeQuery.bind(SecurityEventService);
  const spy: ReturnType<typeof jest.spyOn> = jest
    .spyOn(SecurityEventService, "executeQuery")
    .mockImplementation((async (
      statement: Parameters<typeof SecurityEventService.executeQuery>[0],
      options?: Parameters<typeof SecurityEventService.executeQuery>[1],
    ): Promise<Results> => {
      const query: string =
        typeof statement === "string" ? statement : statement.query;

      statements.push(query);

      const result: Results = await execute(statement, options);
      const body: JsonReadBody = (await result.json()) as JsonReadBody;

      costs.push(costOf(query, body));

      return {
        json: async (): Promise<unknown> => {
          return body;
        },
      } as unknown as Results;
    }) as never);

  try {
    const result: SecurityEventForwardResult =
      await SecurityEventForwarder.forwardDestination(data.destination, {
        sender: data.sender,
        lease: data.lease,
      });

    return { result, statements, costs };
  } finally {
    spy.mockRestore();
  }
}

/*
 * The pages the send read before #12243, statement for statement: each
 * the window's events from the start, sorted, at a growing OFFSET, until
 * one came back short.
 */
async function readOffsetPages(
  client: ClickhouseClient,
  projectId: ObjectID,
): Promise<Array<StatementCost>> {
  const costs: Array<StatementCost> = [];
  const query: string = `SELECT ${SECURITY_EVENT_RECORD_COLUMNS.join(", ")} FROM ${database}.${TABLE_NAME} WHERE projectId = {projectId:String} AND time >= {happenedAfter:DateTime64(9)} AND createdAt > {after:DateTime} AND createdAt <= {until:DateTime} AND NOT has({excluded:Array(String)}, productName) ORDER BY createdAt ASC, _id ASC LIMIT {limit:Int32} OFFSET {offset:Int32}`;

  for (let offset: number = 0; ; offset += FORWARD_PAGE_SIZE) {
    const result: { json: () => Promise<unknown> } = await client.query({
      query,
      query_params: {
        projectId: projectId.toString(),
        happenedAfter: OneUptimeDate.toClickhouseDateTime64(
          new Date(CURSOR.getTime() - 24 * HOUR),
        ),
        after: OneUptimeDate.toClickhouseDateTime(CURSOR),
        until: OneUptimeDate.toClickhouseDateTime(UNTIL),
        excluded: [
          ...getSecurityEventDestinationDefinition(
            SecurityEventDestinationProvider.GoogleSecOps,
          )!.importedProductNames,
          SETUP_TEST_PRODUCT_NAME,
        ],
        limit: FORWARD_PAGE_SIZE,
        offset,
      },
      format: "JSON",
    });
    const body: JsonReadBody = (await result.json()) as JsonReadBody;

    costs.push(costOf(query, body));

    if ((body.data || []).length < FORWARD_PAGE_SIZE) {
      return costs;
    }
  }
}

integration("a destination's send against ClickHouse (#12243)", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  const connections: Array<Connection> = [];
  let original: ConnectableService | null = null;
  const updates: Array<JSONObject> = [];

  beforeAll(async (): Promise<void> => {
    const url: URL = new URL(endpoint!);

    if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
      throw new Error(
        "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
      );
    }

    const options: ClickHouseClientConfigOptions = {
      url: `${url.protocol}//${url.host}`,
      username: decodeURIComponent(url.username) || "default",
      password: decodeURIComponent(url.password),
      database: database,
      request_timeout: 300000,
    };

    clickhouse = new ClickhouseDatabase(options);
    client = await clickhouse.connect(options);

    await createTable(client, clickhouse);

    /*
     * Measured reads leave the query condition cache out, on a server
     * that has one: it remembers the granules a filter ruled out, and
     * would make a read repeated with the same filter look cheap.
     */
    const [conditionCache] = await readJson<{ known: string }>(
      client,
      "SELECT count() AS known FROM system.settings WHERE name = 'use_query_condition_cache'",
    );
    const measuring: ClickHouseSettings = (
      Number(conditionCache?.known || 0) > 0
        ? { use_query_condition_cache: 0 }
        : {}
    ) as ClickHouseSettings;
    const currentOptions: ClickHouseClientConfigOptions = {
      ...options,
      clickhouse_settings: measuring,
    };
    const currentDatabase: ClickhouseDatabase = new ClickhouseDatabase(
      currentOptions,
    );

    connections.push({
      name: "the current analyzer",
      database: currentDatabase,
      client: await currentDatabase.connect(currentOptions),
    });

    const [setting] = await readJson<{ name: string }>(
      client,
      "SELECT name FROM system.settings WHERE name IN ('enable_analyzer', 'allow_experimental_analyzer') ORDER BY name = 'enable_analyzer' DESC LIMIT 1",
    );

    if (setting) {
      const olderOptions: ClickHouseClientConfigOptions = {
        ...options,
        clickhouse_settings: {
          ...measuring,
          [setting.name]: 0,
        } as ClickHouseSettings,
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

    original = {
      database: service.database,
      databaseClient: service.databaseClient,
    };
  });

  afterAll(async (): Promise<void> => {
    jest.restoreAllMocks();

    if (original) {
      service.database = original.database;
      service.databaseClient = original.databaseClient;
    }

    if (client) {
      await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
    }

    for (const connection of connections) {
      await connection.database.disconnect();
    }

    if (clickhouse) {
      await clickhouse.disconnect();
    }
  });

  beforeEach((): void => {
    jest.restoreAllMocks();
    updates.length = 0;

    // The clock, and Postgres: the destination's settings and where its send got to.
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
    jest
      .spyOn(SecurityEventDestinationService, "getSettings")
      .mockResolvedValue({
        provider: SecurityEventDestinationProvider.GoogleSecOps,
        config: {},
        secrets: {},
      });
    jest
      .spyOn(SecurityEventDestinationService, "updateOneById")
      .mockImplementation((async (data: { data: unknown }): Promise<number> => {
        updates.push(data.data as JSONObject);
        return 1;
      }) as never);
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
    beforeEach((): void => {
      useConnection(connections[position]!);
    });

    test("every event of a long window is sent once, in the order ClickHouse keeps arrivals, ties within a second included - and no statement reads at an offset", async () => {
      const projectId: ObjectID = ObjectID.generate();

      // 2,600 events, 150 to a second: both pages past the first end inside a second's ties.
      await insert(
        client,
        projectId,
        arriving({ from: CURSOR, count: 2600, perSecond: 150 }),
      );

      const order: Array<string> = await inArrivalOrder(client, projectId);
      const sender: FakeSender = new FakeSender();
      const reading: SendReading = await readingOfSend({
        destination: destinationOf(projectId),
        sender,
      });

      expect(order).toHaveLength(2600);
      expect(sender.sent).toEqual(order);
      expect(reading.result.failure).toBe("");
      expect(reading.result.partialWindowStart).toBe("");
      expect(updates[0]!["cursor"]).toBe(UNTIL.toISOString());

      for (const statement of reading.statements) {
        expect(statement).not.toContain("OFFSET");
      }

      // The first page; where the next pages end, once; the page up to the one end; the 600 after it.
      expect(reading.statements.map(kindOf)).toEqual([
        "the first page",
        "where the pages end",
        "a page between two ends",
        "a page past the last end",
      ]);
    });

    test("a send that stops among a second's ties goes on from the event after the last it delivered: nothing twice, nothing skipped", async () => {
      const projectId: ObjectID = ObjectID.generate();

      await insert(
        client,
        projectId,
        arriving({ from: CURSOR, count: 2600, perSecond: 150 }),
      );

      const order: Array<string> = await inArrivalOrder(client, projectId);
      const sender: FakeSender = new FakeSender();

      // The SIEM stops at the 1,337th: the 137th of a second's 150, part way through the second page.
      sender.stopAfter = 1337;

      const stopped: SendReading = await readingOfSend({
        destination: destinationOf(projectId),
        sender,
      });

      expect(stopped.result.failure).toContain("HTTP 503");
      expect(stopped.result.partialWindowProcessed).toBe(1337);
      expect(stopped.result.partialWindowLastId).toBe(order[1336]);
      expect(sender.sent).toEqual(order.slice(0, 1337));

      // The SIEM is back.
      sender.stopAfter = null;

      const resumed: SendReading = await readingOfSend({
        destination: destinationOf(
          projectId,
          updates[0]!["lastSendResult"] as JSONObject,
        ),
        sender,
      });

      expect(resumed.result.failure).toBe("");
      expect(resumed.result.sent).toBe(2600 - 1337);
      expect(sender.sent).toEqual(order);
    });

    test("so does a run out of time, and a place kept as a count by a send from before places were kept", async () => {
      const projectId: ObjectID = ObjectID.generate();

      await insert(
        client,
        projectId,
        arriving({ from: CURSOR, count: 2600, perSecond: 150 }),
      );

      const order: Array<string> = await inArrivalOrder(client, projectId);
      const sender: FakeSender = new FakeSender();
      let checks: number = 0;

      // Time for two pages.
      const outOfTime: SendReading = await readingOfSend({
        destination: destinationOf(projectId),
        sender,
        lease: {
          hasTimeLeft: (): boolean => {
            checks++;
            return checks <= 2;
          },
          keep: async (): Promise<boolean> => {
            return true;
          },
        },
      });

      expect(outOfTime.result.partialWindowProcessed).toBe(
        FORWARD_PAGE_SIZE * 2,
      );
      expect(sender.sent).toEqual(order.slice(0, FORWARD_PAGE_SIZE * 2));

      // As a send from before #12243 kept the place: how many were delivered, and no event.
      const kept: JSONObject = updates[0]!["lastSendResult"] as JSONObject;
      const resumed: SendReading = await readingOfSend({
        destination: destinationOf(projectId, {
          partialWindowStart: kept["partialWindowStart"],
          partialWindowProcessed: kept["partialWindowProcessed"],
        }),
        sender,
      });

      expect(resumed.result.sent).toBe(2600 - FORWARD_PAGE_SIZE * 2);
      expect(sender.sent).toEqual(order);

      for (const statement of resumed.statements) {
        expect(statement).not.toContain("OFFSET");
      }
    });
  });

  /*
   * What a window's pages read, against what they read at an offset: a
   * window of 20,000 events and one of 40,000 - the most a run sends in
   * whole pages without reaching its budget - 134 to a second. Once as
   * written, a part of 268 rows for every two seconds of arrivals, as
   * inserts leave them before they are merged; once merged into one part,
   * of granules of 8,192 rows sorted by when the events happened.
   *
   * ClickHouse counts a page's granules twice: it reads the columns it
   * sorts and filters by, keeps the page's thousand events, and then reads
   * the rest of their columns from the same granules (lazy
   * materialization). A page can never read less than the granules its
   * events sit in.
   */
  describe("what a window's pages read", () => {
    const sizes: Array<number> = [20000, 40000];
    const projectIds: Array<ObjectID> = sizes.map((): ObjectID => {
      return ObjectID.generate();
    });
    const lines: Array<string> = [];

    interface Measured {
      count: number;
      send: Array<StatementCost>;
      offset: Array<StatementCost>;
    }

    beforeAll(async (): Promise<void> => {
      // These windows' events alone, so no other test's rows share the parts and granules measured.
      await client.command({
        query: `TRUNCATE TABLE ${database}.${TABLE_NAME}`,
      });
      await client.command({
        query: `SYSTEM STOP MERGES ${database}.${TABLE_NAME}`,
      });

      for (let index: number = 0; index < sizes.length; index++) {
        const events: Array<ArrivingEvent> = arriving({
          from: CURSOR,
          count: sizes[index]!,
          perSecond: 134,
        });

        for (let start: number = 0; start < events.length; start += 268) {
          await insert(
            client,
            projectIds[index]!,
            events.slice(start, start + 268),
          );
        }
      }
    });

    afterAll(async (): Promise<void> => {
      await client.command({
        query: `SYSTEM START MERGES ${database}.${TABLE_NAME}`,
      });

      if (lines.length > 0) {
        process.stdout.write(
          `What the pages of a window read: ${lines.join("; ")}\n`,
        );
      }
    });

    // Each window sent, and read again at an offset: what each way read.
    async function measure(layout: string): Promise<Array<Measured>> {
      useConnection(connections[0]!);

      const measured: Array<Measured> = [];

      for (let index: number = 0; index < sizes.length; index++) {
        const count: number = sizes[index]!;
        const pages: number = count / FORWARD_PAGE_SIZE;
        const projectId: ObjectID = projectIds[index]!;
        const order: Array<string> = await inArrivalOrder(client, projectId);
        const sender: FakeSender = new FakeSender();
        const reading: SendReading = await readingOfSend({
          destination: destinationOf(projectId),
          sender,
        });
        const offset: Array<StatementCost> = await readOffsetPages(
          connections[0]!.client,
          projectId,
        );

        lines.push(
          `${layout}, ${count} events: ${rowsReadBy(reading.costs)} rows (${bytesReadBy(reading.costs)} bytes) in ${reading.costs.length} statements, against ${rowsReadBy(offset)} rows (${bytesReadBy(offset)} bytes) in ${offset.length} at an offset`,
        );

        expect(order).toHaveLength(count);
        expect(sender.sent).toEqual(order);
        expect(reading.result.partialWindowStart).toBe("");

        // The first page; where the others end, once; each of the others; and the read past the last end, which finds none.
        expect(reading.statements.map(kindOf)).toEqual([
          "the first page",
          "where the pages end",
          ...new Array<string>(pages - 1).fill("a page between two ends"),
          "a page past the last end",
        ]);

        /*
         * At an offset, a page reads every event before its own to count
         * them off, so the pages read more the further into the window they
         * are. ClickHouse can skip a part that only holds events past the
         * page, once it has found a thousand before them, so a page near
         * the start need not read the whole window - but most here do.
         */
        expect(offset).toHaveLength(pages + 1);

        offset.forEach((page: StatementCost, index: number): void => {
          expect(page.rows).toBeGreaterThanOrEqual(
            Math.min(count, (index + 1) * FORWARD_PAGE_SIZE),
          );
        });

        expect(rowsReadBy(offset)).toBeGreaterThan((count * pages) / 2);

        measured.push({ count, send: reading.costs, offset });
      }

      return measured;
    }

    function pagesBetweenEnds(
      costs: Array<StatementCost>,
    ): Array<StatementCost> {
      return costs.filter((cost: StatementCost): boolean => {
        return kindOf(cost.statement) === "a page between two ends";
      });
    }

    test("as written: each page reads only the parts its own seconds sit in, so the window is read a few times in all, not once a page", async () => {
      const measured: Array<Measured> = await measure("as written");

      for (const { count, send, offset } of measured) {
        /*
         * A page's thousand events span nine seconds at most, so five parts
         * of 268 rows, read twice over: 2,680 rows wherever in the window
         * it is, however long the window.
         */
        for (const page of pagesBetweenEnds(send)) {
          expect(page.rows).toBeLessThanOrEqual(4 * FORWARD_PAGE_SIZE);
        }

        // The window twice - its first page, and where its pages end - and then each page's own parts.
        expect(rowsReadBy(send)).toBeLessThan(6 * count);
        expect(bytesReadBy(send)).toBeLessThan(bytesReadBy(offset) / 2);
      }
    });

    test("merged: each page reads about a granule twice over, not the window", async () => {
      await client.command({
        query: `SYSTEM START MERGES ${database}.${TABLE_NAME}`,
      });
      await client.command({
        query: `OPTIMIZE TABLE ${database}.${TABLE_NAME} FINAL`,
      });

      const measured: Array<Measured> = await measure("merged");

      for (const { send } of measured) {
        const between: Array<StatementCost> = pagesBetweenEnds(send);

        // A granule, or two where a page's events cross into the next, read twice over.
        expect(rowsReadBy(between) / between.length).toBeLessThanOrEqual(
          4 * 8192,
        );
      }

      // The window of 40,000 is only five granules, where an offset costs least: its pages there still read some two and a half times the rows.
      const { send, offset } = measured[1]!;

      expect(rowsReadBy(send)).toBeLessThan(0.6 * rowsReadBy(offset));
      expect(bytesReadBy(send)).toBeLessThan(0.75 * bytesReadBy(offset));
    });
  });
});

describe("a destination's send against ClickHouse: suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
