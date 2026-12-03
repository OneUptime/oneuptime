import SecurityEvent from "Common/Models/AnalyticsModels/SecurityEvent";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import {
  ClickHouseSettings,
  Results,
} from "Common/Server/Services/AnalyticsDatabaseService";
import { TelemetryServiceMetadata } from "Common/Server/Services/OpenTelemetryIngestService";
import SecurityEventService from "Common/Server/Services/SecurityEventService";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import CorrelationQueries, {
  CorrelationNewValueRow,
  CorrelationReadWindow,
} from "Common/Server/Utils/SecurityEvent/Correlation/CorrelationQueries";
import { buildSecurityEventDbRow } from "Common/Server/Utils/SecurityEvent/SecurityEventRow";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import NormalizedSecurityEvent from "Common/Types/SecurityEvent/NormalizedSecurityEvent";
import OcsfSeverity from "Common/Types/SecurityEvent/OcsfSeverity";
import { DetectionRuleDefinition } from "Common/Types/SecurityEvent/SigmaCorrelation";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import SigmaRuleSetParser from "Common/Utils/SecurityEvent/Sigma/SigmaRuleSetParser";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  SecurityEventShards,
  countShardEvents,
  dropSecurityEventShards,
  shardSecurityEvents,
} from "./Helpers/SecurityEventShards";

/*
 * ------------------------------------------------------------------
 * A First seen (new_value) rule's read against a real ClickHouse server
 * (#12244): what it finds - a value new to a group the history holds,
 * whether the group was seen with that value, with another, or with
 * none, and never for a group the history does not hold - and that it
 * reads the history once, not once for its groups and again for its
 * pairs (four times under the older analyzer). Both analyzers.
 *
 * Each read is also made through a Distributed table over two shards, as a
 * sharded install reads, and finds the same (#12528).
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server,
 * credentials in the URL, and TEST_CLICKHOUSE_TWO_SHARD_CLUSTER at the
 * cluster of two shards that Fixtures/ClickhouseTwoShardCluster.xml gives
 * it (which also defines this suite's own cluster of two,
 * security_new_value_two_shards). From packages/App:
 *
 *   docker run -d --rm --name new-value-ch -p 18244:8123 \
 *     -e CLICKHOUSE_PASSWORD=test \
 *     -v "$(pwd)/Tests/Telemetry/Fixtures/ClickhouseTwoShardCluster.xml:/etc/clickhouse-server/config.d/two-shards.xml" \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18244 \
 *   TEST_CLICKHOUSE_TWO_SHARD_CLUSTER=paged_find_bound_two_shards \
 *     npx jest Tests/Telemetry/SecurityNewValueHistoryClickhouse.test.ts
 *
 * The suite creates and drops only its own databases: one uniquely named,
 * and its cluster's two shard databases. The App Test workflow provides
 * the server and the cluster, and the guard at the bottom fails the run
 * there if either ever goes missing.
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

/*
 * Set where Fixtures/ClickhouseTwoShardCluster.xml is installed, which
 * defines this suite's own cluster of two, security_new_value_two_shards.
 */
const twoShardFixture: string | undefined =
  process.env["TEST_CLICKHOUSE_TWO_SHARD_CLUSTER"];
const TWO_SHARD_CLUSTER: string = "security_new_value_two_shards";

jest.setTimeout(300000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;
const sharded: typeof describe.skip = twoShardFixture
  ? describe
  : describe.skip;

const database: string = `security_new_value_test_${process.pid}_${Date.now()}`;

const MINUTE: number = 60 * 1000;
const HOUR: number = 60 * MINUTE;
const DAY: number = 24 * HOUR;
const GRANULE: number = 8192;

const TABLE_NAME: string = new SecurityEvent().tableName;

// The run: from an hour ago, on the minute, for 50 minutes; "seen before" reaches back 30 days.
const START: Date = new Date(Math.floor(Date.now() / MINUTE) * MINUTE - HOUR);
const END: Date = new Date(START.getTime() + 50 * MINUTE);
const HISTORY_FROM: Date = new Date(START.getTime() - 30 * DAY);

const SIGN_INS: ObjectID = ObjectID.generate();
const DEVICES: ObjectID = ObjectID.generate();
const BUSY: ObjectID = ObjectID.generate();
const ANOTHER_PROJECT: ObjectID = ObjectID.generate();

const SERVICE_METADATA: TelemetryServiceMetadata = {
  serviceName: "First seen fixtures",
  primaryEntityId: ObjectID.generate(),
  primaryEntityType: ServiceType.OpenTelemetry,
  dataRententionInDays: 45,
  serviceRetentionConfig: null,
  serviceRetentionInDays: null,
  projectRetentionConfig: null,
  projectRetentionInDays: 45,
};

const SUCCESSFUL_SIGN_IN: string = `title: Successful sign-in
name: successful_sign_in
detection:
  selection:
    className: Authentication
    statusName: Success
  condition: selection`;

// A value per account: the address it signed in from.
const NEW_ADDRESS: string = `title: Sign-in from a new address
correlation:
  type: new_value
  rules: [successful_sign_in]
  group-by: [principalUser]
  timespan: 30d
  condition:
    field: principalIp
---
${SUCCESSFUL_SIGN_IN}`;

// Two fields a group, two a value: an account on a device, and where from to what.
const NEW_ROUTE: string = `title: A new address and target for an account on a device
correlation:
  type: new_value
  rules: [successful_sign_in]
  group-by: [principalUser, principalHost]
  timespan: 30d
  condition:
    field: [principalIp, targetHost]
---
${SUCCESSFUL_SIGN_IN}`;

interface SignIn {
  project: ObjectID;
  // From START: negative before the run.
  at: number;
  user: string;
  host?: string;
  address: string;
  target?: string;
  failed?: boolean;
}

function minutes(count: number): number {
  return count * MINUTE;
}

function days(count: number): number {
  return count * DAY;
}

let sequence: number = 0;

function row(signIn: SignIn): JSONObject {
  sequence++;

  const normalized: NormalizedSecurityEvent = {
    time: new Date(START.getTime() + signIn.at),
    eventUid: `first-seen-${sequence}`,
    categoryUid: 3,
    categoryName: "Identity & Access Management",
    classUid: 3002,
    className: "Authentication",
    activityName: "Logon",
    severityId: 1,
    severityName: OcsfSeverity.Informational,
    statusName: signIn.failed ? "Failure" : "Success",
    message: `${signIn.user} signed in from ${signIn.address || "nowhere"}`,
    vendorName: "Fixture",
    productName: "Fixture",
    ruleId: "",
    ruleName: "",
    mitreTactics: [],
    mitreTechniques: [],
    principalUser: signIn.user,
    principalHost: signIn.host || "",
    principalIp: signIn.address,
    principalProcess: "",
    processName: "",
    processPath: "",
    processCommandLine: "",
    parentProcessName: "",
    parentProcessPath: "",
    parentProcessCommandLine: "",
    targetUser: "",
    targetHost: signIn.target || "",
    targetIp: "",
    targetPort: 0,
    targetResource: "",
    observables: [signIn.user, signIn.address].filter(
      (value: string): boolean => {
        return Boolean(value);
      },
    ),
    attributes: {},
  };

  return buildSecurityEventDbRow({
    normalized,
    projectId: signIn.project,
    serviceMetadata: SERVICE_METADATA,
    retentionDays: 45,
  });
}

const FIXTURES: Array<SignIn> = [
  // alice: one address for weeks; this run, it and two new ones.
  ...[2, 9, 19].map((ago: number): SignIn => {
    return {
      project: SIGN_INS,
      at: -days(ago),
      user: "alice",
      address: "10.0.0.1",
    };
  }),
  { project: SIGN_INS, at: minutes(5), user: "alice", address: "10.0.0.1" },
  { project: SIGN_INS, at: minutes(10), user: "alice", address: "10.0.0.2" },
  { project: SIGN_INS, at: minutes(12), user: "alice", address: "10.0.0.2" },
  { project: SIGN_INS, at: minutes(20), user: "alice", address: "10.0.0.3" },
  // bob: seen, but never with an address. Any address is new for him.
  { project: SIGN_INS, at: -days(3), user: "bob", address: "" },
  { project: SIGN_INS, at: -days(4), user: "bob", address: "" },
  { project: SIGN_INS, at: minutes(15), user: "bob", address: "10.0.0.9" },
  // carol: never seen. Not new for her, just new.
  { project: SIGN_INS, at: minutes(16), user: "carol", address: "10.0.0.5" },
  // dave: seen only before the 30 days the rule looks back.
  { project: SIGN_INS, at: -days(40), user: "dave", address: "10.0.0.7" },
  { project: SIGN_INS, at: minutes(17), user: "dave", address: "10.0.0.8" },
  // erin: seen only in another project.
  {
    project: ANOTHER_PROJECT,
    at: -days(5),
    user: "erin",
    address: "10.0.0.8",
  },
  { project: SIGN_INS, at: minutes(18), user: "erin", address: "10.0.0.10" },
  // frank: the address he always uses.
  { project: SIGN_INS, at: -days(6), user: "frank", address: "10.0.0.4" },
  { project: SIGN_INS, at: minutes(19), user: "frank", address: "10.0.0.4" },
  // gina: only failed sign-ins before, which the rule does not count.
  {
    project: SIGN_INS,
    at: -days(7),
    user: "gina",
    address: "10.0.0.6",
    failed: true,
  },
  { project: SIGN_INS, at: minutes(21), user: "gina", address: "10.0.0.11" },
  // hank: a sign-in with no address is no value; his own address is none new.
  { project: SIGN_INS, at: -days(8), user: "hank", address: "10.0.0.12" },
  { project: SIGN_INS, at: minutes(22), user: "hank", address: "" },
  { project: SIGN_INS, at: minutes(23), user: "hank", address: "10.0.0.12" },
  // ivan: alice's address is hers; for him it is new.
  { project: SIGN_INS, at: -days(2), user: "ivan", address: "10.0.0.20" },
  { project: SIGN_INS, at: minutes(25), user: "ivan", address: "10.0.0.1" },

  // henry on laptop-1: one route before; this run, it, and two that differ in one field each.
  {
    project: DEVICES,
    at: -days(3),
    user: "henry",
    host: "laptop-1",
    address: "10.1.0.1",
    target: "srv-a",
  },
  {
    project: DEVICES,
    at: minutes(5),
    user: "henry",
    host: "laptop-1",
    address: "10.1.0.1",
    target: "srv-a",
  },
  {
    project: DEVICES,
    at: minutes(6),
    user: "henry",
    host: "laptop-1",
    address: "10.1.0.1",
    target: "srv-b",
  },
  {
    project: DEVICES,
    at: minutes(7),
    user: "henry",
    host: "laptop-1",
    address: "10.1.0.2",
    target: "srv-a",
  },
  // henry on laptop-2: that device never seen with him.
  {
    project: DEVICES,
    at: minutes(8),
    user: "henry",
    host: "laptop-2",
    address: "10.1.0.1",
    target: "srv-a",
  },
  // iris on laptop-3: seen from an address with no target; with one, the route is new.
  {
    project: DEVICES,
    at: -days(4),
    user: "iris",
    host: "laptop-3",
    address: "10.1.0.5",
  },
  {
    project: DEVICES,
    at: minutes(9),
    user: "iris",
    host: "laptop-3",
    address: "10.1.0.5",
    target: "srv-c",
  },
  {
    project: DEVICES,
    at: minutes(10),
    user: "iris",
    host: "laptop-3",
    address: "10.1.0.5",
  },
];

/*
 * A busy project: 200,000 sign-ins over the 20 days before the run, 400
 * accounts from 10 addresses each; in the run, 20,000 by 200 of them, half
 * from addresses they used before and half from 50 new ones each.
 */
const BUSY_HISTORY_ROWS: number = 200000;
const BUSY_RUN_ROWS: number = 20000;

function busyInsert(data: {
  rows: number;
  from: Date;
  spanInMs: number;
  account: string;
  address: string;
}): string {
  return `INSERT INTO ${database}.${TABLE_NAME} (_id, projectId, primaryEntityId, primaryEntityType, time, createdAt, eventUid, categoryUid, classUid, className, statusName, severityId, severityName, message, principalUser, principalIp, observables, retentionDate)
    SELECT
      toString(generateUUIDv7(number)),
      '${BUSY.toString()}',
      '${SERVICE_METADATA.primaryEntityId.toString()}',
      'OpenTelemetry',
      happened,
      toDateTime(happened),
      concat('busy-', toString(number), '-', toString(happened)),
      3,
      3002,
      'Authentication',
      'Success',
      1,
      'Informational',
      'A sign-in',
      account,
      address,
      [account, address],
      now() + toIntervalDay(45)
    FROM (
      SELECT
        number,
        toDateTime64('${data.from.toISOString().replace("T", " ").replace("Z", "")}', 9, 'UTC') + toIntervalMillisecond(intDiv(number * ${data.spanInMs}, ${data.rows})) AS happened,
        ${data.account} AS account,
        ${data.address} AS address
      FROM numbers(${data.rows})
    )`;
}

// A read made on one table and through two shards.
interface ShardedRead {
  name: string;
  yaml: string;
  projectId: ObjectID;
  limit: number;
}

interface Connection {
  name: string;
  database: ClickhouseDatabase;
  client: ClickhouseClient;
  options: ClickHouseClientConfigOptions;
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
): Promise<Array<T>> {
  const result: { json: () => Promise<unknown> } = await client.query({
    query,
    format: "JSONEachRow",
  });

  return (await result.json()) as Array<T>;
}

function parse(
  yaml: string,
): Extract<DetectionRuleDefinition, { kind: "correlation" }> {
  const definition: DetectionRuleDefinition = SigmaRuleSetParser.parse(yaml);

  if (definition.kind !== "correlation") {
    throw new Error("expected a correlation");
  }

  return definition;
}

function windowOf(projectId: ObjectID): CorrelationReadWindow {
  return {
    projectId,
    readFrom: START,
    startTime: START,
    endTime: END,
  };
}

// What a group's finding says, its new values in order: groupArray keeps them in no order of its own.
interface Found {
  group: string;
  newValues: Array<string>;
  newValueCount: number;
  matchCount: number;
  firstSeenAt: string;
}

function found(rows: Array<CorrelationNewValueRow>): Array<Found> {
  return rows
    .map((row: CorrelationNewValueRow): Found => {
      return {
        group: row.values.join(" / "),
        newValues: [...row.newValues].sort(),
        newValueCount: row.newValueCount,
        matchCount: row.matchCount,
        firstSeenAt: row.firstSeenAt ? row.firstSeenAt.toISOString() : "",
      };
    })
    .sort((first: Found, second: Found): number => {
      return first.group.localeCompare(second.group);
    });
}

// A read of new values, and the rows ClickHouse read for it.
async function readNewValues(data: {
  yaml: string;
  projectId: ObjectID;
  limit: number;
}): Promise<{ rows: Array<CorrelationNewValueRow>; rowsRead: number }> {
  const definition: Extract<DetectionRuleDefinition, { kind: "correlation" }> =
    parse(data.yaml);
  let rowsRead: number = 0;
  const execute: typeof SecurityEventService.executeQuery =
    SecurityEventService.executeQuery.bind(SecurityEventService);
  const spy: ReturnType<typeof jest.spyOn> = jest
    .spyOn(SecurityEventService, "executeQuery")
    .mockImplementation((async (
      statement: Parameters<typeof SecurityEventService.executeQuery>[0],
      options?: Parameters<typeof SecurityEventService.executeQuery>[1],
    ): Promise<Results> => {
      const result: Results = await execute(statement, options);
      const body: { statistics?: { rows_read?: number } } =
        (await result.json()) as { statistics?: { rows_read?: number } };

      rowsRead += Number(body.statistics?.rows_read || 0);

      return {
        json: async (): Promise<unknown> => {
          return body;
        },
      } as unknown as Results;
    }) as never);

  try {
    const rows: Array<CorrelationNewValueRow> =
      await CorrelationQueries.findNewValueGroups({
        window: windowOf(data.projectId),
        historyFrom: HISTORY_FROM,
        correlation: definition.correlation,
        steps: definition.steps,
        limit: data.limit,
      });

    return { rows, rowsRead };
  } finally {
    spy.mockRestore();
  }
}

integration("a First seen rule's read against ClickHouse (#12244)", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  const connections: Array<Connection> = [];
  let original: ConnectableService | null = null;
  // The busy project's events before the run, and in it.
  let busyHistoryRows: number = 0;
  let busyRunRows: number = 0;
  const lines: Array<string> = [];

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

    // The model's own table, its bloom indexes on the typed columns included.
    const model: SecurityEvent = new SecurityEvent();
    const generator: StatementGenerator<SecurityEvent> =
      new StatementGenerator<SecurityEvent>({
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
      options: currentOptions,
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
        options: olderOptions,
      });
    }

    original = {
      database: service.database,
      databaseClient: service.databaseClient,
    };

    await client.insert({
      table: `${database}.${TABLE_NAME}`,
      format: "JSONEachRow",
      values: FIXTURES.map(row),
    });

    await client.command({
      query: busyInsert({
        rows: BUSY_HISTORY_ROWS,
        from: new Date(START.getTime() - days(20)),
        spanInMs: days(19),
        account: "concat('busy-', toString(number % 400))",
        address:
          "concat('10.2.', toString(number % 400), '.', toString(intDiv(number, 400) % 10))",
      }),
    });
    await client.command({
      query: busyInsert({
        rows: BUSY_RUN_ROWS,
        from: new Date(START.getTime() + minutes(1)),
        spanInMs: minutes(40),
        account: "concat('busy-', toString(number % 200))",
        address:
          "concat('10.2.', toString(number % 200), '.', toString(if(intDiv(number, 200) % 2 = 0, intDiv(number, 200) % 10, 100 + intDiv(number, 200))))",
      }),
    });

    const [counts] = await readJson<{ before: string; during: string }>(
      client,
      `SELECT countIf(time < toDateTime64('${START.toISOString().replace("T", " ").replace("Z", "")}', 9, 'UTC')) AS before, countIf(time >= toDateTime64('${START.toISOString().replace("T", " ").replace("Z", "")}', 9, 'UTC')) AS during FROM ${database}.${TABLE_NAME} WHERE projectId = '${BUSY.toString()}'`,
    );

    busyHistoryRows = Number(counts?.before || 0);
    busyRunRows = Number(counts?.during || 0);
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

    if (lines.length > 0) {
      process.stdout.write(`${lines.join("\n")}\n`);
    }
  });

  test("the server knows the older analyzer, so both are run, and the busy project's events are all there", () => {
    expect(
      connections.map((connection: Connection): string => {
        return connection.name;
      }),
    ).toEqual(["the current analyzer", "the older analyzer"]);
    expect(busyHistoryRows).toBe(BUSY_HISTORY_ROWS);
    expect(busyRunRows).toBe(BUSY_RUN_ROWS);
  });

  describe.each([
    ["the current analyzer", 0],
    ["the older analyzer", 1],
  ])("through %s", (name: string, position: number) => {
    beforeEach((): void => {
      useConnection(connections[position]!);
    });

    test("a value is new for an account the history holds, whatever it was seen with - never for one it does not", async () => {
      const { rows } = await readNewValues({
        yaml: NEW_ADDRESS,
        projectId: SIGN_INS,
        limit: 50,
      });

      expect(found(rows)).toEqual([
        {
          group: "alice",
          newValues: ["10.0.0.2", "10.0.0.3"],
          newValueCount: 2,
          matchCount: 3,
          firstSeenAt: new Date(START.getTime() + minutes(10)).toISOString(),
        },
        {
          group: "bob",
          newValues: ["10.0.0.9"],
          newValueCount: 1,
          matchCount: 1,
          firstSeenAt: new Date(START.getTime() + minutes(15)).toISOString(),
        },
        {
          group: "ivan",
          newValues: ["10.0.0.1"],
          newValueCount: 1,
          matchCount: 1,
          firstSeenAt: new Date(START.getTime() + minutes(25)).toISOString(),
        },
      ]);

      // The most recent first.
      expect(
        rows.map((row: CorrelationNewValueRow): string => {
          return row.values[0]!;
        }),
      ).toEqual(["ivan", "bob", "alice"]);
      expect(rows[0]!.sampleMessage).toBe("ivan signed in from 10.0.0.1");
      expect(rows[0]!.sampleObservables).toEqual(["ivan", "10.0.0.1"]);
    });

    test("groups and values of two fields each: a group seen with one of a value's fields empty is seen, and that value is not its new one", async () => {
      const { rows } = await readNewValues({
        yaml: NEW_ROUTE,
        projectId: DEVICES,
        limit: 50,
      });

      expect(
        found(rows).map((finding: Found): Partial<Found> => {
          return {
            group: finding.group,
            newValues: finding.newValues,
            newValueCount: finding.newValueCount,
          };
        }),
      ).toEqual([
        {
          group: "henry / laptop-1",
          newValues: ["10.1.0.1 / srv-b", "10.1.0.2 / srv-a"],
          newValueCount: 2,
        },
        {
          group: "iris / laptop-3",
          newValues: ["10.1.0.5 / srv-c"],
          newValueCount: 1,
        },
      ]);
    });

    test("a busy project: the history is read once, and the run's events twice", async () => {
      const { rows, rowsRead } = await readNewValues({
        yaml: NEW_ADDRESS,
        projectId: BUSY,
        limit: 500,
      });

      // Each of the run's 200 accounts signed in from 50 new addresses, once each.
      expect(rows).toHaveLength(200);

      for (const finding of rows) {
        expect(finding.newValueCount).toBe(50);
        expect(finding.matchCount).toBe(50);
        expect(finding.newValues).toHaveLength(10);
      }

      lines.push(
        `A First seen read through ${name}: ${rowsRead} rows, for ${busyHistoryRows} events before the run and ${busyRunRows} in it.`,
      );

      /*
       * Every event of the history, once: its accounts sign in all through
       * it, so no granule of it can be left out. The run's twice at most:
       * for the accounts the history is read for, and for its pairs. A
       * granule's worth more at most, where another project's events share
       * one. Read as it was, the history was read twice and the run three
       * times - 460,065 rows here - and under the older analyzer the history
       * four times: 900,111 rows. Now 240,000 through either.
       */
      expect(rowsRead).toBeGreaterThanOrEqual(busyHistoryRows + busyRunRows);
      expect(rowsRead).toBeLessThanOrEqual(
        busyHistoryRows + 2 * busyRunRows + 2 * GRANULE,
      );
    });
  });

  test("EXPLAIN indexes = 1 of the busy project's read, for the record", async () => {
    const definition: Extract<
      DetectionRuleDefinition,
      { kind: "correlation" }
    > = parse(NEW_ADDRESS);
    const statement: Statement = CorrelationQueries.buildNewValueStatement({
      window: windowOf(BUSY),
      historyFrom: HISTORY_FROM,
      correlation: definition.correlation,
      steps: definition.steps,
      tableName: `${database}.${TABLE_NAME}`,
      limit: 500,
    });
    const result: { text: () => Promise<string> } =
      await connections[0]!.client.query({
        query: `EXPLAIN indexes = 1 ${statement.query}`,
        query_params: statement.query_params,
        format: "TabSeparatedRaw",
      });
    const plan: string = await result.text();

    lines.push(`EXPLAIN indexes = 1 of a First seen read:\n${plan}`);

    /*
     * The plan's reads of the table, each from its ReadFromMergeTree to the
     * next (an IN set's own read is not drawn). The history's is the one
     * narrowed to the run's groups: one, streamed into the join. Before,
     * both reads of the history built IN sets, and no read was narrowed so.
     */
    const reads: Array<string> = plan.split("ReadFromMergeTree").slice(1);

    expect(
      reads.filter((read: string): boolean => {
        return read.includes(" IN subquery");
      }),
    ).toHaveLength(1);
    expect(plan).toContain("Strictness: semi");
  });
  /*
   * A sharded install (#12528): the same events through a Distributed
   * table over two shards, each event on the shard its eventUid sends it
   * to. The history read keeps to the run's groups with an IN of the run's
   * own read, which every shard would have read again from both: ClickHouse
   * refused that (Code 288, distributed_product_mode = 'deny'), so a First
   * seen rule failed on a sharded install. The read now asks for 'global':
   * the run's groups are read once and handed to both shards. What it
   * reads is what one table reads, and each shard's copy of the run's
   * groups besides.
   */
  sharded("through two shards", () => {
    const READS: Array<ShardedRead> = [
      {
        name: "a new address",
        yaml: NEW_ADDRESS,
        projectId: SIGN_INS,
        limit: 50,
      },
      { name: "a new route", yaml: NEW_ROUTE, projectId: DEVICES, limit: 50 },
      {
        name: "the busy project",
        yaml: NEW_ADDRESS,
        projectId: BUSY,
        limit: 500,
      },
    ];
    let shards: SecurityEventShards | null = null;
    const shardedConnections: Array<Connection> = [];
    // What each read finds on one table.
    const onOneTable: Map<string, Array<Found>> = new Map<
      string,
      Array<Found>
    >();

    beforeAll(async (): Promise<void> => {
      useConnection(connections[0]!);

      for (const read of READS) {
        onOneTable.set(read.name, found((await readNewValues(read)).rows));
      }

      shards = await shardSecurityEvents({
        client,
        clickhouse,
        cluster: TWO_SHARD_CLUSTER,
        fromTable: `${database}.${TABLE_NAME}`,
        shardOf: "cityHash64(eventUid) % 2",
      });

      for (const connection of connections) {
        const options: ClickHouseClientConfigOptions = {
          ...connection.options,
          database: shards.readDatabase,
        };
        const shardedDatabase: ClickhouseDatabase = new ClickhouseDatabase(
          options,
        );

        shardedConnections.push({
          name: connection.name,
          database: shardedDatabase,
          client: await shardedDatabase.connect(options),
          options,
        });
      }
    });

    afterAll(async (): Promise<void> => {
      useConnection(connections[0]!);

      for (const connection of shardedConnections) {
        await connection.database.disconnect();
      }

      await dropSecurityEventShards({ client, shards });
    });

    test("each shard holds some of each project's events", async () => {
      for (const projectId of [SIGN_INS, DEVICES, BUSY]) {
        const counts: Array<number> = await countShardEvents({
          client,
          shards: shards!,
          projectId: projectId.toString(),
        });

        expect(counts).toHaveLength(2);
        expect(counts[0]!).toBeGreaterThan(0);
        expect(counts[1]!).toBeGreaterThan(0);
      }
    });

    describe.each([
      ["the current analyzer", 0],
      ["the older analyzer", 1],
    ])("through %s", (name: string, position: number) => {
      beforeEach((): void => {
        useConnection(shardedConnections[position]!);
      });

      test.each(
        READS.map((read: ShardedRead): [string, ShardedRead] => {
          return [read.name, read];
        }),
      )(
        "%s: what one table finds",
        async (_readName: string, read: ShardedRead): Promise<void> => {
          const { rows, rowsRead } = await readNewValues(read);

          expect(rows.length).toBeGreaterThan(0);
          expect(found(rows)).toEqual(onOneTable.get(read.name));

          if (read.projectId === BUSY) {
            lines.push(
              `A First seen read through two shards and ${name}: ${rowsRead} rows.`,
            );

            /*
             * The history once and the run's events twice at most, as on
             * one table - and each shard's copy of the run's groups, a row
             * for each of the run's pairs: 262,050 rows here, where one
             * table reads 240,000. Read twice, the history alone would be
             * 400,000.
             */
            expect(rowsRead).toBeGreaterThanOrEqual(
              busyHistoryRows + busyRunRows,
            );
            expect(rowsRead).toBeLessThanOrEqual(
              busyHistoryRows + 2 * busyRunRows + 4 * GRANULE,
            );
          }
        },
      );
    });
  });
});

describe("a First seen rule's read against ClickHouse: suite wiring", () => {
  test("runs whenever the suite is under CI, on one shard and on two", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
      expect(twoShardFixture).toBeTruthy();
    }
  });
});
