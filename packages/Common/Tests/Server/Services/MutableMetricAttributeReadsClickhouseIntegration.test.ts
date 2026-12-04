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
import MutableMetric from "../../../Models/AnalyticsModels/MutableMetric";
import ClickhouseDatabase from "../../../Server/Infrastructure/ClickhouseDatabase";
import GlobalCache from "../../../Server/Infrastructure/GlobalCache";
import MutableMetricService from "../../../Server/Services/MutableMetricService";
import TelemetryAttributeServiceInstance, {
  TelemetryAttributeService,
} from "../../../Server/Services/TelemetryAttributeService";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "../../../Server/Utils/AnalyticsDatabase/StatementGenerator";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import TelemetryType from "../../../Types/Telemetry/TelemetryType";

/*
 * THE KEYS AND VALUES OF A METRIC THE PLATFORM RECORDS ITSELF, IN A REAL
 * CLICKHOUSE (#12724).
 *
 * A metric OneUptime records itself (an incident's time to resolve, ...)
 * keeps every version of each point, so its attribute keys and values are
 * read through each point's latest version: `argMax(attributes, version)
 * AS attributes`, and so on, in a subquery. Those aliases were bound as
 * Identifier parameters, `AS {p1:Identifier}`, which ClickHouse 24.8 refuses
 * as a syntax error: on 24.8 no key or value of these metrics was offered.
 * They are written as text now (bareIdentifier). Here the reads run on a
 * table made as the model makes it:
 *
 *   - the keys and values are the latest version's, of points not deleted
 *     and not past retention, of the caller's project and metric;
 *   - each statement as sent binds no alias.
 *
 * Opt in against a local ClickHouse server, for example
 *   docker run --rm -p 127.0.0.1:8193:8123 -e CLICKHOUSE_PASSWORD=test clickhouse/clickhouse-server:24.8.14.39
 * then TEST_CLICKHOUSE_URL=http://default:test@localhost:8193 npx jest <this file>.
 * The suite creates and removes only its own uniquely named database.
 */
const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];
jest.setTimeout(300000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;
const database: string = `mutable_metric_attributes_${process.pid}_${Date.now()}`;

const PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000127240",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000127241",
);
const SERVICE_ID: string = "0192f1a0-0000-7000-8000-00000012724a";
const METRIC: string = "oneuptime.incident.time_to_resolve";

let admin: ClickHouseClient;
let client: ClickHouseClient;
let sent: Array<Statement> = [];

async function run(statement: Statement): Promise<unknown> {
  sent.push(statement);

  return client.query({
    query: statement.query,
    query_params: statement.query_params,
    format: "JSON",
  });
}

// A time ClickHouse reads in a JSON row: UTC, no zone.
function clickhouseTime(date: Date): string {
  return date.toISOString().replace("T", " ").replace("Z", "");
}

function clickhouseDate(date: Date): string {
  return date.toISOString().slice(0, 10);
}

interface PointVersion {
  project?: ObjectID | undefined;
  name?: string | undefined;
  point: string;
  version: number;
  attributes: Record<string, string>;
  isDeleted?: boolean | undefined;
  pastRetention?: boolean | undefined;
}

function rowOf(data: PointVersion): JSONObject {
  const now: Date = new Date();
  const time: Date = new Date(now.getTime() - 60 * 60 * 1000);
  const retention: Date = new Date(
    now.getTime() + (data.pastRetention ? -2 : 30) * 24 * 60 * 60 * 1000,
  );

  return {
    projectId: (data.project || PROJECT_ID).toString(),
    primaryEntityId: SERVICE_ID,
    primaryEntityType: "Service",
    name: data.name || METRIC,
    metricPointId: data.point,
    metricPointType: "Gauge",
    time: clickhouseTime(time),
    timeUnixNano: (BigInt(time.getTime()) * BigInt(1000000)).toString(),
    attributes: data.attributes,
    attributeKeys: Object.keys(data.attributes),
    value: 1,
    version: data.version,
    isDeleted: data.isDeleted === true,
    retentionDate: clickhouseDate(retention),
  };
}

integration("a platform metric's keys and values, in a real ClickHouse", () => {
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

    // The credentials the URL names, as CI writes it; else config.env's.
    const options: {
      url: string;
      username: string;
      password: string;
      request_timeout: number;
    } = {
      url: `${url.protocol}//${url.host}`,
      username:
        decodeURIComponent(url.username) ||
        process.env["CLICKHOUSE_USER"] ||
        "default",
      password: url.username
        ? decodeURIComponent(url.password)
        : process.env["CLICKHOUSE_PASSWORD"] || "",
      request_timeout: 300000,
    };

    admin = createClient(options);
    await admin.command({ query: `CREATE DATABASE ${database}` });

    // The service names its table bare: this database is the client's own.
    client = createClient({ ...options, database });

    const model: MutableMetric = new MutableMetric();
    const columns: Statement = new StatementGenerator<MutableMetric>({
      modelType: MutableMetric,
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

    await client.insert({
      table: `${database}.${model.tableName}`,
      values: [
        // A point whose attributes changed: its latest version is read.
        rowOf({ point: "a", version: 1, attributes: { severity: "low" } }),
        rowOf({
          point: "a",
          version: 2,
          attributes: { severity: "high", team: "ops" },
        }),
        // A point deleted in its latest version.
        rowOf({ point: "b", version: 1, attributes: { region: "eu" } }),
        rowOf({
          point: "b",
          version: 2,
          attributes: { region: "eu" },
          isDeleted: true,
        }),
        // A point past retention, another project's, another metric's.
        rowOf({
          point: "c",
          version: 1,
          attributes: { stale: "x" },
          pastRetention: true,
        }),
        rowOf({
          point: "d",
          version: 1,
          attributes: { elsewhere: "y" },
          project: OTHER_PROJECT_ID,
        }),
        rowOf({
          point: "e",
          version: 1,
          attributes: { other: "z" },
          name: "oneuptime.alert.time_to_resolve",
        }),
      ],
      format: "JSONEachRow",
    });

    jest
      .spyOn(MutableMetricService, "executeQuery")
      .mockImplementation(run as never);
  });

  beforeEach(() => {
    sent = [];
    TelemetryAttributeService.clearValueSuggestionCache();

    // No cache between reads: each test asks ClickHouse.
    jest.spyOn(GlobalCache, "getJSONObject").mockResolvedValue(null as never);
    jest.spyOn(GlobalCache, "setJSON").mockResolvedValue(undefined as never);
  });

  afterAll(async (): Promise<void> => {
    if (client) {
      await client.close();
    }

    if (admin) {
      try {
        await admin.command({ query: `DROP DATABASE IF EXISTS ${database}` });
      } finally {
        await admin.close();
      }
    }

    jest.restoreAllMocks();
  });

  test("the keys are the latest version's, of points neither deleted nor past retention", async () => {
    const keys: Array<string> =
      await TelemetryAttributeServiceInstance.fetchAttributes({
        projectId: PROJECT_ID,
        telemetryType: TelemetryType.Metric,
        metricName: METRIC,
      });

    expect([...keys].sort()).toEqual(["severity", "team"]);
    expect(sent.length).toBe(1);
  });

  test("a key's values are the latest version's", async () => {
    expect(
      await TelemetryAttributeServiceInstance.fetchAttributeValues({
        projectId: PROJECT_ID,
        telemetryType: TelemetryType.Metric,
        metricName: METRIC,
        attributeKey: "severity",
      }),
    ).toEqual(["high"]);
    expect(
      await TelemetryAttributeServiceInstance.fetchAttributeValues({
        projectId: PROJECT_ID,
        telemetryType: TelemetryType.Metric,
        metricName: METRIC,
        attributeKey: "region",
      }),
    ).toEqual([]);
  });

  test("each statement sent binds no alias: each is written as text, as 24.8 reads it", async () => {
    await TelemetryAttributeServiceInstance.fetchAttributes({
      projectId: PROJECT_ID,
      telemetryType: TelemetryType.Metric,
      metricName: METRIC,
    });
    await TelemetryAttributeServiceInstance.fetchAttributeValues({
      projectId: PROJECT_ID,
      telemetryType: TelemetryType.Metric,
      metricName: METRIC,
      attributeKey: "team",
    });

    expect(sent.length).toBe(2);

    for (const statement of sent) {
      expect(statement.query).not.toMatch(/\bAS\s+\{p\d+(_\w+)?:/);
      expect(statement.query).toContain(
        "argMax(attributes, version) AS attributes",
      );
      expect(statement.query).toContain("argMax(time, version) AS time");
    }
  });
});
